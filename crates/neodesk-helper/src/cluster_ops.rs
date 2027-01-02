// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged Unified Multi-Node Compute Cluster helper operations (`H188` / `H293`).
//!
//! All privileged OS integration for NeoDesk Cluster runs here with strict argument validation,
//! zero shell invocation, and `0600` root-only credential hygiene:
//!
//! 1. **Thunderbolt Daisy-Chain Fabric (`nd-cluster0`):** Layer-2 STP bridge (`MTU 65520`,
//!    `10.240.x.y/16`, without enabling L3 `ip_forward`) moved exclusively into the dedicated
//!    restricted `firewalld` zone `neodesk-cluster` (only the 6 cluster ports; Wi-Fi and Ethernet
//!    remain strictly locked down), plus `udev`-triggered auto-activation when Cluster mode is on.
//! 2. **Kernel-Level Pooled Remote RAM (`nvme-tcp` / `nvmet-tcp` + `brd` + `dm-crypt`):** Exports
//!    `1..=64` GiB (strictly `<= 50%` of host available RAM) bound ONLY to `nd-cluster0`'s
//!    `10.240.x.y:4420` with mandatory exclusive single-host NQN ACL (`attr_allow_any_host = 0`),
//!    refusing export/unexport while an active port 4420 peer is connected, and attaches remote
//!    peers' RAM tiers with fast cable-unplug timeouts wrapped in ephemeral random-key
//!    `AES-256-XTS` `dm-crypt` encryption before `mkswap` / `swapon -p 100`.
//! 3. **Unified Distributed Compilation Pool (`sccache-dist`):** Manages root-only `0600` configs
//!    and `client.token` strictly inside `0700` `/run/neodesk-sccache/` (never creating, `chmod`ing,
//!    or `chown`ing files in `$HOME` or `/run/user/<uid>`), reuses coordinator credentials across
//!    restarts until `cluster-build-down` rotates them, and prints `client_token=<tok>` on stdout
//!    so the unprivileged calling process writes its own `~/.config/sccache/config`.

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use neodesk_core::cluster::{
    CLUSTER_BRIDGE, CLUSTER_ENABLED_MARKER, CLUSTER_MTU, CLUSTER_RUNTIME_DIR, DEFAULT_CONTROL_PORT,
    DEFAULT_DISCOVERY_PORT, DEFAULT_LLM_RPC_PORT, DEFAULT_NVME_PORT, DEFAULT_SCCACHE_SCHEDULER_PORT,
    DEFAULT_SCCACHE_SERVER_PORT, MAX_RAM_EXPORT_GIB, NVME_RAM_SUBSYS_NQN, SCCACHE_RUNTIME_DIR,
    fabric_cidr_for_machine_id, is_valid_cluster_cidr, is_valid_cluster_ip,
};

use crate::{Environment, HelperError, IP, SYSTEMCTL};

const MODPROBE: &str = "/usr/bin/modprobe";
const FIREWALL_CMD: &str = "/usr/bin/firewall-cmd";
const NVME: &str = "/usr/bin/nvme";
const CRYPTSETUP: &str = "/usr/bin/cryptsetup";
const MKSWAP: &str = "/usr/bin/mkswap";
const SWAPON: &str = "/usr/bin/swapon";
const SWAPOFF: &str = "/usr/bin/swapoff";
const SCCACHE_DIST: &str = "/usr/bin/sccache-dist";
const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
const MOUNT: &str = "/usr/bin/mount";
const BWRAP: &str = "/usr/bin/bwrap";
const CLUSTER_FIREWALL_ZONE: &str = "neodesk-cluster";
const SCCACHE_SCHEDULER_UNIT: &str = "neodesk-sccache-scheduler";
const SCCACHE_SERVER_UNIT: &str = "neodesk-sccache-server";
const NVMET_PORT_ID: &str = "1";
const MAX_TOKEN_LEN: usize = 4096;
const MIN_HOST_NQN_LEN: usize = 8;
const MAX_HOST_NQN_LEN: usize = 223;
const RAM_MAPPER_PREFIX: &str = "ndram-crypt-";

struct ClusterPaths {
    enabled_marker: PathBuf,
    machine_id: PathBuf,
    proc_meminfo: PathBuf,
    proc_swaps: PathBuf,
    proc_net_tcp: PathBuf,
    sys_block: PathBuf,
    nvmet_root: PathBuf,
    sys_nvme: PathBuf,
    cluster_run_dir: PathBuf,
    sccache_run_dir: PathBuf,
    sccache_cache_dir: PathBuf,
}

impl ClusterPaths {
    fn from_env(env: &Environment<'_>) -> Self {
        if env.is_test_mock() {
            let root = env.sys_net.parent().unwrap_or_else(|| Path::new("/tmp"));
            Self {
                enabled_marker: root.join("etc/neodesk/cluster-enabled"),
                machine_id: root.join("etc/machine-id"),
                proc_meminfo: root.join("proc/meminfo"),
                proc_swaps: root.join("proc/swaps"),
                proc_net_tcp: root.join("proc/net/tcp"),
                sys_block: root.join("sys/block"),
                nvmet_root: root.join("sys/kernel/config/nvmet"),
                sys_nvme: root.join("sys/class/nvme"),
                cluster_run_dir: root.join("run/neodesk-cluster"),
                sccache_run_dir: root.join("run/neodesk-sccache"),
                sccache_cache_dir: root.join("var/cache/neodesk-sccache"),
            }
        } else {
            Self {
                enabled_marker: PathBuf::from(CLUSTER_ENABLED_MARKER),
                machine_id: PathBuf::from("/etc/machine-id"),
                proc_meminfo: PathBuf::from("/proc/meminfo"),
                proc_swaps: PathBuf::from("/proc/swaps"),
                proc_net_tcp: PathBuf::from("/proc/net/tcp"),
                sys_block: PathBuf::from("/sys/block"),
                nvmet_root: PathBuf::from("/sys/kernel/config/nvmet"),
                sys_nvme: PathBuf::from("/sys/class/nvme"),
                cluster_run_dir: PathBuf::from(CLUSTER_RUNTIME_DIR),
                sccache_run_dir: PathBuf::from(SCCACHE_RUNTIME_DIR),
                sccache_cache_dir: PathBuf::from("/var/cache/neodesk-sccache"),
            }
        }
    }
}

fn thunderbolt_ifaces_in(sys_net: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(sys_net) else { return out };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(iface) = name.to_str() else { continue };
        let driver = fs::read_link(entry.path().join("device/driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let subsystem = fs::read_link(entry.path().join("device/subsystem"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if driver == "thunderbolt-net" || subsystem == "thunderbolt" || iface.starts_with("thunderbolt") {
            out.push(iface.to_owned());
        }
    }
    out.sort();
    out
}

fn firewalld_active(env: &Environment<'_>) -> bool {
    if env.is_test_mock() {
        return true;
    }
    Path::new(FIREWALL_CMD).is_file()
        && Command::new(SYSTEMCTL).args(["is-active", "--quiet", "firewalld"]).status().is_ok_and(|s| s.success())
}

fn cluster_firewall_ports() -> [String; 6] {
    [
        format!("{DEFAULT_CONTROL_PORT}/tcp"),
        format!("{DEFAULT_DISCOVERY_PORT}/udp"),
        format!("{DEFAULT_NVME_PORT}/tcp"),
        format!("{DEFAULT_LLM_RPC_PORT}/tcp"),
        format!("{DEFAULT_SCCACHE_SERVER_PORT}/tcp"),
        format!("{DEFAULT_SCCACHE_SCHEDULER_PORT}/tcp"),
    ]
}

fn configure_cluster_firewall_zone(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let info_arg = format!("--info-zone={CLUSTER_FIREWALL_ZONE}");
    let zone_arg = format!("--zone={CLUSTER_FIREWALL_ZONE}");
    let new_zone_arg = format!("--new-zone={CLUSTER_FIREWALL_ZONE}");
    let change_arg = format!("--change-interface={CLUSTER_BRIDGE}");
    let ports = cluster_firewall_ports();

    let zone_exists = (env.run)(&[FIREWALL_CMD, &info_arg]) == 0;
    if zone_exists {
        // Persist the bridge-to-zone binding even when upgrading an existing `neodesk-cluster`
        // zone so subsequent `firewall-cmd --reload` / firewalld restarts never drop `nd-cluster0`
        // back into the default `public` zone (#509).
        let rc_perm_iface = (env.run)(&[FIREWALL_CMD, "--permanent", &zone_arg, &change_arg]);
        if rc_perm_iface != 0 {
            return Err(HelperError::Failed(format!(
                "failed to permanently assign {CLUSTER_BRIDGE} to firewalld zone {CLUSTER_FIREWALL_ZONE} (exit {rc_perm_iface})"
            )));
        }
    } else {
        let _ = (env.run)(&[FIREWALL_CMD, "--permanent", &new_zone_arg]);
        for port in &ports {
            let add_port_arg = format!("--add-port={port}");
            let rc = (env.run)(&[FIREWALL_CMD, "--permanent", &zone_arg, &add_port_arg]);
            if rc != 0 {
                return Err(HelperError::Failed(format!(
                    "failed to add permanent port {port} to firewalld zone {CLUSTER_FIREWALL_ZONE} (exit {rc})"
                )));
            }
        }
        let rc_perm_iface = (env.run)(&[FIREWALL_CMD, "--permanent", &zone_arg, &change_arg]);
        if rc_perm_iface != 0 {
            return Err(HelperError::Failed(format!(
                "failed to permanently assign {CLUSTER_BRIDGE} to firewalld zone {CLUSTER_FIREWALL_ZONE} (exit {rc_perm_iface})"
            )));
        }
        let rc_reload = (env.run)(&[FIREWALL_CMD, "--reload"]);
        if rc_reload != 0 {
            return Err(HelperError::Failed(format!(
                "failed to reload firewalld after creating zone {CLUSTER_FIREWALL_ZONE} (exit {rc_reload})"
            )));
        }
    }

    for port in &ports {
        let add_port_arg = format!("--add-port={port}");
        let rc = (env.run)(&[FIREWALL_CMD, &zone_arg, &add_port_arg]);
        if rc != 0 {
            return Err(HelperError::Failed(format!(
                "failed to add runtime port {port} to firewalld zone {CLUSTER_FIREWALL_ZONE} (exit {rc})"
            )));
        }
    }

    let rc_iface = (env.run)(&[FIREWALL_CMD, &zone_arg, &change_arg]);
    if rc_iface != 0 {
        return Err(HelperError::Failed(format!(
            "failed to assign {CLUSTER_BRIDGE} to firewalld zone {CLUSTER_FIREWALL_ZONE} (exit {rc_iface})"
        )));
    }
    Ok(())
}

fn write_secret_file_0600(path: &Path, content: &str) -> Result<(), HelperError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("neodesk-tmp");
    let _ = fs::remove_file(&tmp);
    let fd = rustix::fs::open(
        &tmp,
        rustix::fs::OFlags::WRONLY
            | rustix::fs::OFlags::CREATE
            | rustix::fs::OFlags::EXCL
            | rustix::fs::OFlags::NOFOLLOW,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .map_err(std::io::Error::from)?;
    let mut file = fs::File::from(fd);
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_available_mem_kib(meminfo_path: &Path) -> Result<u64, HelperError> {
    let raw = fs::read_to_string(meminfo_path)
        .map_err(|err| HelperError::Failed(format!("cannot read {}: {err}", meminfo_path.display())))?;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:")
            && let Some(kib) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok())
        {
            return Ok(kib);
        }
    }
    Err(HelperError::Failed(format!("MemAvailable missing in {}", meminfo_path.display())))
}

fn active_bridge_ipv4(env: &Environment<'_>) -> Option<String> {
    let bridge_dir = env.sys_net.join(CLUSTER_BRIDGE);
    if !bridge_dir.exists() {
        return None;
    }
    if env.is_test_mock() {
        return fs::read_to_string(bridge_dir.join(".mock_ipv4"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
    }
    neodesk_core::cluster::cluster_fabric_ipv4()
}

fn read_stdin_payload(env: &mut Environment<'_>) -> Result<String, HelperError> {
    if let Some(preset) = env.pin_stdin.take() {
        return Ok(preset);
    }
    let mut buf = String::new();
    std::io::stdin().take((MAX_TOKEN_LEN * 2) as u64).read_to_string(&mut buf)?;
    Ok(buf)
}

fn valid_token_value(tok: &str) -> bool {
    !tok.is_empty()
        && tok.len() <= MAX_TOKEN_LEN
        && !tok.chars().any(|c| c.is_control() || matches!(c, '"' | '\\' | '\''))
}

fn is_valid_host_nqn(nqn: &str) -> bool {
    (MIN_HOST_NQN_LEN..=MAX_HOST_NQN_LEN).contains(&nqn.len())
        && !nqn.contains("..")
        && !nqn.starts_with(['.', '-'])
        && nqn.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'_' | b'-'))
}

fn is_valid_nvme_block_dev(dev: &str) -> bool {
    let Some(rest) = dev.strip_prefix("/dev/nvme") else {
        return false;
    };
    let Some((ctrl, ns)) = rest.split_once('n') else {
        return false;
    };
    !ctrl.is_empty()
        && !ns.is_empty()
        && ctrl.bytes().all(|b| b.is_ascii_digit())
        && ns.bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_ram_mapper_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(RAM_MAPPER_PREFIX) else {
        return false;
    };
    let Some((oct3, oct4)) = rest.split_once('-') else {
        return false;
    };
    !oct3.is_empty()
        && !oct4.is_empty()
        && oct3.bytes().all(|b| b.is_ascii_digit())
        && oct4.bytes().all(|b| b.is_ascii_digit())
}

fn cluster_ip_octets(ip: &str) -> Option<(&str, &str)> {
    if !is_valid_cluster_ip(ip) {
        return None;
    }
    let mut parts = ip.split('.');
    let _ = (parts.next()?, parts.next()?);
    let oct3 = parts.next()?;
    let oct4 = parts.next()?;
    Some((oct3, oct4))
}

/// Derive a per-node `NVMe-oF` subsystem NQN (`neodesk-ram-<oct3>-<oct4>`) from a validated
/// `10.240.<oct3>.<oct4>` cluster IP so 2..N linked nodes never collide under Linux `NVMe` multipath.
fn nvme_ram_nqn_for_ip(ip: &str) -> Option<String> {
    let (oct3, oct4) = cluster_ip_octets(ip)?;
    Some(format!("{NVME_RAM_SUBSYS_NQN}-{oct3}-{oct4}"))
}

/// Short `mkswap -L` label (`<= 13` bytes, strictly within Linux's 15-byte swap label limit).
fn nvme_ram_swap_label_for_ip(ip: &str) -> Option<String> {
    let (oct3, oct4) = cluster_ip_octets(ip)?;
    Some(format!("ndram-{oct3}-{oct4}"))
}

/// Derive the ephemeral `dm-crypt` mapper name (`ndram-crypt-<oct3>-<oct4>`) for a remote RAM peer.
fn nvme_ram_mapper_name_for_ip(ip: &str) -> Option<String> {
    let (oct3, oct4) = cluster_ip_octets(ip)?;
    Some(format!("{RAM_MAPPER_PREFIX}{oct3}-{oct4}"))
}

fn parse_ram_attach_record(raw: &str) -> (Option<String>, Option<String>) {
    let mut backing_dev = None;
    let mut mapper_name = None;
    for line in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if backing_dev.is_none() && is_valid_nvme_block_dev(line) {
            backing_dev = Some(line.to_owned());
        } else if mapper_name.is_none() {
            let candidate = line.strip_prefix("/dev/mapper/").unwrap_or(line);
            if is_valid_ram_mapper_name(candidate) {
                mapper_name = Some(candidate.to_owned());
            }
        }
    }
    (backing_dev, mapper_name)
}

fn attached_ram_ips(cluster_run_dir: &Path) -> Vec<String> {
    let mut ips = Vec::new();
    let Ok(entries) = fs::read_dir(cluster_run_dir) else {
        return ips;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(fname) = name.to_str() else { continue };
        if let Some(ip) = fname.strip_prefix("ram-attach-").and_then(|s| s.strip_suffix(".dev"))
            && is_valid_cluster_ip(ip)
        {
            ips.push(ip.to_owned());
        }
    }
    ips.sort();
    ips
}

/// Normalize a sysfs `NVMe` namespace directory name (including multipath `nvme1c1n1` -> `/dev/nvme1n1`)
/// into a validated `/dev/nvme<subsys>n<ns>` block device path.
fn normalize_nvme_ns_dev(sysfs_name: &str) -> Option<String> {
    let rest = sysfs_name.strip_prefix("nvme")?;
    let (head, ns) = rest.split_once('n')?;
    if ns.is_empty() || !ns.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let subsys = head.split_once('c').map_or(head, |(s, _)| s);
    if subsys.is_empty() || !subsys.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let dev = format!("/dev/nvme{subsys}n{ns}");
    is_valid_nvme_block_dev(&dev).then_some(dev)
}

fn find_nvme_ram_device(
    sys_nvme: &Path,
    expected_nqn: &str,
    target_ip: &str,
    require_dev_exists: bool,
) -> Option<String> {
    let entries = fs::read_dir(sys_nvme).ok()?;
    let needle = format!("traddr={target_ip}");
    let mut matches = Vec::new();
    for entry in entries.flatten() {
        let ctrl_dir = entry.path();
        let ctrl_name = entry.file_name();
        let Some(ctrl_str) = ctrl_name.to_str() else { continue };
        let subsys = fs::read_to_string(ctrl_dir.join("subsysnqn")).unwrap_or_default();
        if subsys.trim() != expected_nqn {
            continue;
        }
        let addr = fs::read_to_string(ctrl_dir.join("address")).unwrap_or_default();
        let ip_matches = addr.split([',', ' ', '\n', '\r']).any(|tok| tok.trim() == needle);
        if !ip_matches {
            continue;
        }
        // Scan controller directory for namespace entries (`nvme1n1` or multipath `nvme1c1n1`).
        if let Ok(children) = fs::read_dir(&ctrl_dir) {
            for child in children.flatten() {
                let cname = child.file_name();
                let Some(cstr) = cname.to_str() else { continue };
                if let Some(dev) = normalize_nvme_ns_dev(cstr)
                    && (!require_dev_exists || Path::new(&dev).exists())
                {
                    matches.push(dev);
                }
            }
        }
        // Also inspect the parent `nvme-subsystem` symlink (`ctrl_dir/subsystem` -> `nvme-subsysX/nvmeXn1`).
        if matches.is_empty()
            && let Ok(sub_children) = fs::read_dir(ctrl_dir.join("subsystem"))
        {
            for child in sub_children.flatten() {
                let cname = child.file_name();
                let Some(cstr) = cname.to_str() else { continue };
                if let Some(dev) = normalize_nvme_ns_dev(cstr)
                    && (!require_dev_exists || Path::new(&dev).exists())
                {
                    matches.push(dev);
                }
            }
        }
        if matches.is_empty() && !require_dev_exists {
            let fallback = format!("/dev/{ctrl_str}n1");
            if is_valid_nvme_block_dev(&fallback) {
                matches.push(fallback);
            }
        }
    }
    matches.sort();
    matches.into_iter().next()
}

/// Parse `/proc/net/tcp` and return `true` if ANY socket is `ESTABLISHED` (`01`) on local port
/// `DEFAULT_NVME_PORT` (`4420` / `0x1144`), indicating an active remote NVMe-TCP RAM swap client.
///
/// Always fails CLOSED (`true`) if `/proc/net/tcp` cannot be read so an active remote peer's swap
/// is never torn down blindly when `/proc` inspection fails.
fn has_active_nvme_tcp_client(proc_net_tcp: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(proc_net_tcp) else {
        return true;
    };
    for line in raw.lines() {
        let mut cols = line.split_whitespace();
        let Some(_sl) = cols.next() else { continue };
        let Some(local_addr) = cols.next() else { continue };
        let Some(_rem_addr) = cols.next() else { continue };
        let Some(state) = cols.next() else { continue };
        if let Some((_ip_hex, port_hex)) = local_addr.split_once(':')
            && u16::from_str_radix(port_hex, 16).ok() == Some(DEFAULT_NVME_PORT)
            && u8::from_str_radix(state, 16).ok() == Some(0x01)
        {
            return true;
        }
    }
    false
}

/// Resolve `<dev_dir>/mapper/<mapper_name>` if it is a symlink pointing to `dm-<N>`, returning
/// `/dev/dm-<N>` so it can be matched against `/proc/swaps` entries.
fn resolve_mapper_dm_dev(dev_dir: &Path, mapper_name: &str) -> Option<String> {
    let mapper_path = dev_dir.join("mapper").join(mapper_name);
    let target = fs::read_link(&mapper_path).ok()?;
    let fname = target.file_name()?.to_str()?;
    let suffix = fname.strip_prefix("dm-")?;
    if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) { Some(format!("/dev/{fname}")) } else { None }
}

/// Inspect `/proc/swaps` to determine whether the remote RAM swap device (`/dev/mapper/<mapper>`,
/// its resolved `/dev/dm-*` node, or the recorded backing `/dev/nvme*` device) is still active.
/// Returns `Err` if `/proc/swaps` cannot be read so callers fail closed.
fn is_ram_swap_active(
    paths: &ClusterPaths,
    dev_dir: &Path,
    mapper_name: &str,
    raw_dev: Option<&str>,
) -> Result<bool, std::io::Error> {
    let content = fs::read_to_string(&paths.proc_swaps)?;
    let mapper_dev = format!("/dev/mapper/{mapper_name}");
    let resolved_dm = resolve_mapper_dm_dev(dev_dir, mapper_name);
    let raw_basename = raw_dev.and_then(|p| Path::new(p).file_name()).and_then(|n| n.to_str());

    for line in content.lines() {
        let Some(first_col) = line.split_whitespace().next() else {
            continue;
        };
        if first_col == "Filename" {
            continue;
        }
        let dev_entry = first_col.trim_end_matches("\\040(deleted)");
        if dev_entry == mapper_dev || raw_dev == Some(dev_entry) || resolved_dm.as_deref() == Some(dev_entry) {
            return Ok(true);
        }
        if let Some(dm_name) = dev_entry.strip_prefix("/dev/")
            && let Some(suffix) = dm_name.strip_prefix("dm-")
            && !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit())
        {
            if fs::read_to_string(paths.sys_block.join(dm_name).join("dm/name")).is_ok_and(|n| n.trim() == mapper_name)
            {
                return Ok(true);
            }
            if let Some(base) = raw_basename
                && paths.sys_block.join(dm_name).join("slaves").join(base).exists()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn cpu_cores_count() -> u32 {
    fs::read_to_string("/proc/cpuinfo")
        .ok()
        .map_or(1, |raw| u32::try_from(raw.lines().filter(|l| l.starts_with("processor")).count()).unwrap_or(1))
        .max(1)
}

/// Bring up the Thunderbolt daisy-chain L2 STP bridge (`nd-cluster0`, MTU `65520`) at `cidr`.
///
/// Moves ONLY `nd-cluster0` into the dedicated restricted `firewalld` zone `neodesk-cluster`
/// (allowing strictly the 6 cluster ports) without enabling L3 `ip_forward`, keeping Wi-Fi and
/// Ethernet completely locked down.
pub(crate) fn cluster_fabric_up(cidr: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    cluster_fabric_up_inner(cidr, true, env)
}

fn cluster_fabric_up_inner(cidr: &str, write_marker: bool, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !is_valid_cluster_cidr(cidr) {
        return Err(HelperError::Refused(format!(
            "invalid cluster fabric CIDR {cidr:?} (must be 10.240.<1..254>.<1..254>/16)"
        )));
    }
    let paths = ClusterPaths::from_env(env);
    let mtu = CLUSTER_MTU.to_string();
    let _ = (env.run)(&[MODPROBE, "thunderbolt_net"]);

    if !env.sys_net.join(CLUSTER_BRIDGE).exists() {
        let rc = (env.run)(&[
            IP,
            "link",
            "add",
            "name",
            CLUSTER_BRIDGE,
            "type",
            "bridge",
            "stp_state",
            "1",
            "forward_delay",
            "200",
        ]);
        if rc != 0 && !env.sys_net.join(CLUSTER_BRIDGE).exists() {
            return Err(HelperError::Failed(format!("failed to create bridge {CLUSTER_BRIDGE} (exit {rc})")));
        }
    }
    let rc_up = (env.run)(&[IP, "link", "set", "dev", CLUSTER_BRIDGE, "mtu", &mtu, "up"]);
    if rc_up != 0 {
        return Err(HelperError::Failed(format!("failed to bring up {CLUSTER_BRIDGE} at MTU {mtu} (exit {rc_up})")));
    }
    let rc_addr = (env.run)(&[IP, "addr", "replace", cidr, "dev", CLUSTER_BRIDGE]);
    if rc_addr != 0 {
        return Err(HelperError::Failed(format!("failed to assign {cidr} to {CLUSTER_BRIDGE} (exit {rc_addr})")));
    }

    let tb_ifaces = thunderbolt_ifaces_in(&env.sys_net);
    let mut failed_ifaces = Vec::new();
    for iface in &tb_ifaces {
        let rc = (env.run)(&[IP, "link", "set", "dev", iface, "mtu", &mtu, "master", CLUSTER_BRIDGE, "up"]);
        if rc != 0 {
            let _ = writeln!(
                std::io::stderr(),
                "neodesk-helper: warning: failed to enslave {iface} into {CLUSTER_BRIDGE} (exit {rc})"
            );
            failed_ifaces.push(iface.clone());
        }
    }
    if !tb_ifaces.is_empty() && failed_ifaces.len() == tb_ifaces.len() {
        return Err(HelperError::Failed(format!(
            "failed to enslave Thunderbolt interface(s) into {CLUSTER_BRIDGE}: {}",
            failed_ifaces.join(", ")
        )));
    }

    // Isolate physical Thunderbolt P2P traffic into the dedicated restricted `neodesk-cluster`
    // firewalld zone (exact 6 cluster ports ONLY — never open ports on default/public/Wi-Fi zones).
    if firewalld_active(env) {
        configure_cluster_firewall_zone(env)?;
    }

    // Mark Cluster mode enabled for udev Thunderbolt hotplug (`75-neodesk-thunderbolt-cluster.rules`).
    // Skipped in `cluster-fabric-auto`, where the marker already exists and `/etc/neodesk` is
    // mounted strictly read-only (`ProtectSystem=strict` + `ReadOnlyPaths=/etc/neodesk`).
    if write_marker {
        if let Some(parent) = paths.enabled_marker.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&paths.enabled_marker, format!("{cidr}\n"))?;
        fs::set_permissions(&paths.enabled_marker, fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}

/// Tear down the Thunderbolt daisy-chain bridge (`nd-cluster0`), first detaching any active remote
/// RAM tiers and unexporting local RAM so the kernel never hangs on a vanished bridge, then clear
/// the hotplug marker and remove `nd-cluster0` from `firewalld`. Refuses teardown if any local
/// remote-RAM swap fails `swapoff` while still active in `/proc/swaps`, or if a remote peer is
/// still connected on port 4420.
pub(crate) fn cluster_fabric_down(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let paths = ClusterPaths::from_env(env);
    for ip in attached_ram_ips(&paths.cluster_run_dir) {
        cluster_ram_detach(&ip, env)?;
    }
    cluster_ram_unexport(env)?;

    let _ = fs::remove_file(&paths.enabled_marker);
    for iface in thunderbolt_ifaces_in(&env.sys_net) {
        let _ = (env.run)(&[IP, "link", "set", "dev", &iface, "nomaster"]);
    }
    let _ = (env.run)(&[IP, "link", "delete", CLUSTER_BRIDGE, "type", "bridge"]);
    if firewalld_active(env) {
        let remove_arg = format!("--remove-interface={CLUSTER_BRIDGE}");
        let zone_arg = format!("--zone={CLUSTER_FIREWALL_ZONE}");
        let _ = (env.run)(&[FIREWALL_CMD, &zone_arg, &remove_arg]);
        let _ = (env.run)(&[FIREWALL_CMD, "--permanent", &zone_arg, &remove_arg]);
        // Also clean up any legacy assignment from older versions that used `trusted`.
        let _ = (env.run)(&[FIREWALL_CMD, "--zone=trusted", &remove_arg]);
        let _ = (env.run)(&[FIREWALL_CMD, "--permanent", "--zone=trusted", &remove_arg]);
    }
    Ok(())
}

/// Hotplug entry point invoked by `neodesk-cluster-fabric@.service` when a `thunderbolt*` net
/// interface appears. Strictly a no-op when Cluster mode is Off (`/etc/neodesk/cluster-enabled` absent).
/// Reuses the saved CIDR from `/etc/neodesk/cluster-enabled` when valid so the node IP never drifts,
/// and never writes to `/etc/neodesk` (read-only under `ProtectSystem=strict`).
pub(crate) fn cluster_fabric_auto(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let paths = ClusterPaths::from_env(env);
    if !paths.enabled_marker.is_file() {
        return Ok(());
    }
    if thunderbolt_ifaces_in(&env.sys_net).is_empty() {
        return Ok(());
    }
    let saved_cidr = fs::read_to_string(&paths.enabled_marker)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|c| is_valid_cluster_cidr(c));
    let cidr = saved_cidr.unwrap_or_else(|| {
        let mid = fs::read_to_string(&paths.machine_id).unwrap_or_else(|_| "neodesk-default-node".to_owned());
        fabric_cidr_for_machine_id(&mid)
    });
    cluster_fabric_up_inner(&cidr, false, env)
}

/// Open ONLY the Curve25519 SPEKE PAKE + HMAC-SHA256 authenticated cluster control port (`44710/tcp`) on the default active
/// `firewalld` zone in runtime-only mode (never `--permanent`, so reboot automatically closes it
/// unless the cluster daemon re-opens it).
pub(crate) fn cluster_lan_port_open(env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !firewalld_active(env) {
        return Ok(());
    }
    let add_arg = format!("--add-port={DEFAULT_CONTROL_PORT}/tcp");
    let rc = (env.run)(&[FIREWALL_CMD, &add_arg]);
    if rc != 0 {
        return Err(HelperError::Failed(format!(
            "failed to open runtime cluster LAN port {DEFAULT_CONTROL_PORT}/tcp in firewalld (exit {rc})"
        )));
    }
    Ok(())
}

/// Remove the runtime-only cluster control port (`44710/tcp`) from the default active `firewalld` zone.
pub(crate) fn cluster_lan_port_close(env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !firewalld_active(env) {
        return Ok(());
    }
    let remove_arg = format!("--remove-port={DEFAULT_CONTROL_PORT}/tcp");
    let rc = (env.run)(&[FIREWALL_CMD, &remove_arg]);
    if rc != 0 {
        return Err(HelperError::Failed(format!(
            "failed to close runtime cluster LAN port {DEFAULT_CONTROL_PORT}/tcp in firewalld (exit {rc})"
        )));
    }
    Ok(())
}

fn teardown_nvmet_configfs(nvmet_root: &Path) {
    let port_dir = nvmet_root.join("ports").join(NVMET_PORT_ID);
    let port_subsys_dir = port_dir.join("subsystems");
    if let Ok(entries) = fs::read_dir(&port_subsys_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|n| n == NVME_RAM_SUBSYS_NQN || n.starts_with(&format!("{NVME_RAM_SUBSYS_NQN}-")))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let _ = fs::remove_dir(&port_subsys_dir);
    for attr in ["addr_traddr", "addr_trtype", "addr_trsvcid", "addr_adrfam"] {
        let _ = fs::remove_file(port_dir.join(attr));
    }
    let _ = fs::remove_dir(&port_dir);

    let subsys_root = nvmet_root.join("subsystems");
    let hosts_root = nvmet_root.join("hosts");
    if let Ok(entries) = fs::read_dir(&subsys_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name
                .to_str()
                .is_some_and(|n| n == NVME_RAM_SUBSYS_NQN || n.starts_with(&format!("{NVME_RAM_SUBSYS_NQN}-")))
            {
                continue;
            }
            let subsys_dir = entry.path();
            let allowed_dir = subsys_dir.join("allowed_hosts");
            if let Ok(allowed) = fs::read_dir(&allowed_dir) {
                for host_entry in allowed.flatten() {
                    let host_name = host_entry.file_name();
                    let _ = fs::remove_file(host_entry.path());
                    let _ = fs::remove_dir(hosts_root.join(host_name));
                }
            }
            let _ = fs::remove_dir(&allowed_dir);
            let ns_dir = subsys_dir.join("namespaces/1");
            if ns_dir.join("enable").exists() {
                let _ = fs::write(ns_dir.join("enable"), "0");
            }
            let _ = fs::remove_file(ns_dir.join("enable"));
            let _ = fs::remove_file(ns_dir.join("device_path"));
            let _ = fs::remove_dir(&ns_dir);
            let _ = fs::remove_dir(subsys_dir.join("namespaces"));
            let _ = fs::remove_file(subsys_dir.join("attr_allow_any_host"));
            let _ = fs::remove_dir(&subsys_dir);
        }
    }
}

fn configure_nvmet_export(
    nvmet_root: &Path,
    subsys_nqn: &str,
    fabric_ip: &str,
    allowed_hostnqn: &str,
) -> Result<(), HelperError> {
    let subsys_dir = nvmet_root.join("subsystems").join(subsys_nqn);
    let ns_dir = subsys_dir.join("namespaces/1");
    let port_dir = nvmet_root.join("ports").join(NVMET_PORT_ID);
    let port_subsys_dir = port_dir.join("subsystems");
    let port_link = port_subsys_dir.join(subsys_nqn);

    fs::create_dir_all(&ns_dir)?;
    fs::write(subsys_dir.join("attr_allow_any_host"), "0")?;
    let host_dir = nvmet_root.join("hosts").join(allowed_hostnqn);
    let allowed_dir = subsys_dir.join("allowed_hosts");
    fs::create_dir_all(&host_dir)?;
    fs::create_dir_all(&allowed_dir)?;
    let allowed_link = allowed_dir.join(allowed_hostnqn);
    if allowed_link.symlink_metadata().is_ok() {
        let _ = fs::remove_file(&allowed_link);
    }
    symlink(&host_dir, &allowed_link)?;

    fs::write(ns_dir.join("device_path"), "/dev/ram0")?;
    fs::write(ns_dir.join("enable"), "1")?;

    fs::create_dir_all(&port_subsys_dir)?;
    fs::write(port_dir.join("addr_traddr"), fabric_ip)?;
    fs::write(port_dir.join("addr_trtype"), "tcp")?;
    fs::write(port_dir.join("addr_trsvcid"), DEFAULT_NVME_PORT.to_string())?;
    fs::write(port_dir.join("addr_adrfam"), "ipv4")?;
    if port_link.symlink_metadata().is_ok() {
        let _ = fs::remove_file(&port_link);
    }
    symlink(&subsys_dir, &port_link)?;
    Ok(())
}

/// Export `gib` GiB (`1..=64`, strictly `<= 50%` of host available RAM) as an `nvmet-tcp` RAM block
/// device (`/dev/ram0`) bound STRICTLY to `nd-cluster0`'s `10.240.x.y:4420` address.
///
/// Always enforces exclusive single-host access by requiring a validated `allowed_hostnqn`,
/// writing `attr_allow_any_host = "0"`, and linking ONLY `nvmet/hosts/<allowed_hostnqn>` into
/// `subsystems/<subsys_nqn>/allowed_hosts/<allowed_hostnqn>` before binding the port. Refuses to
/// modify an active export while a remote peer is connected on port 4420.
pub(crate) fn cluster_ram_export(
    gib_raw: &str,
    allowed_hostnqn: &str,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    if gib_raw.is_empty() || !gib_raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HelperError::Refused(format!(
            "invalid RAM export size {gib_raw:?} (expected integer 1..={MAX_RAM_EXPORT_GIB} GiB)"
        )));
    }
    let Ok(gib) = gib_raw.parse::<u32>() else {
        return Err(HelperError::Refused(format!(
            "invalid RAM export size {gib_raw:?} (expected integer 1..={MAX_RAM_EXPORT_GIB} GiB)"
        )));
    };
    if !(1..=MAX_RAM_EXPORT_GIB).contains(&gib) {
        return Err(HelperError::Refused(format!(
            "invalid RAM export size {gib_raw:?} (expected integer 1..={MAX_RAM_EXPORT_GIB} GiB)"
        )));
    }
    if !is_valid_host_nqn(allowed_hostnqn) {
        return Err(HelperError::Refused(format!(
            "invalid NVMe host NQN {allowed_hostnqn:?} (expected {MIN_HOST_NQN_LEN}..={MAX_HOST_NQN_LEN} chars of [A-Za-z0-9.:_-])"
        )));
    }

    let paths = ClusterPaths::from_env(env);
    let avail_kib = read_available_mem_kib(&paths.proc_meminfo)?;
    let requested_kib = u64::from(gib) * 1024 * 1024;
    if avail_kib == 0 || requested_kib > avail_kib / 2 {
        return Err(HelperError::Refused(format!(
            "refusing to export {gib} GiB: exceeds 50% of host available RAM ({} MiB available)",
            avail_kib / 1024
        )));
    }

    let fabric_ip = active_bridge_ipv4(env).ok_or_else(|| {
        HelperError::Refused(format!(
            "{CLUSTER_BRIDGE} is not up with a valid 10.240.x.y IPv4 address (enable Thunderbolt fabric first)"
        ))
    })?;
    if !is_valid_cluster_ip(&fabric_ip) {
        return Err(HelperError::Refused(format!(
            "refusing non-cluster bind IP {fabric_ip:?} on {CLUSTER_BRIDGE} (must be strictly 10.240.<1..254>.<1..254>)"
        )));
    }

    if has_active_nvme_tcp_client(&paths.proc_net_tcp) {
        return Err(HelperError::Failed(
            "refusing to modify/unexport RAM pool while a remote peer is actively connected on port 4420 — detach the peer first"
                .to_owned(),
        ));
    }

    // Tear down any previous export before resizing `/dev/ram0`. Fail loudly if `brd` cannot be
    // unloaded while `/dev/ram0` is still busy instead of silently keeping the stale size (`M7`).
    teardown_nvmet_configfs(&paths.nvmet_root);
    let rc_rm_brd = (env.run)(&[MODPROBE, "-r", "brd"]);
    if rc_rm_brd != 0 && env.dev_dir.join("ram0").exists() {
        return Err(HelperError::Failed(
            "cannot unload brd while /dev/ram0 is still in use (detach active peer RAM swap first)".to_owned(),
        ));
    }

    let rd_size = format!("rd_size={requested_kib}");
    if (env.run)(&[MODPROBE, "brd", "rd_nr=1", &rd_size, "max_part=0"]) != 0 {
        return Err(HelperError::Failed("failed to load brd RAM block device module".to_owned()));
    }
    if (env.run)(&[MODPROBE, "nvmet"]) != 0 {
        let _ = (env.run)(&[MODPROBE, "-r", "brd"]);
        return Err(HelperError::Failed("failed to load nvmet kernel module".to_owned()));
    }
    if (env.run)(&[MODPROBE, "nvmet-tcp"]) != 0 {
        let _ = (env.run)(&[MODPROBE, "-r", "brd"]);
        return Err(HelperError::Failed("failed to load nvmet-tcp kernel module".to_owned()));
    }

    if !env.is_test_mock() && !paths.nvmet_root.exists() {
        let _ = (env.run)(&[MOUNT, "-t", "configfs", "none", "/sys/kernel/config"]);
    }

    let subsys_nqn = nvme_ram_nqn_for_ip(&fabric_ip).ok_or_else(|| {
        let _ = (env.run)(&[MODPROBE, "-r", "brd"]);
        HelperError::Refused(format!("cannot derive NVMe NQN from cluster IP {fabric_ip:?}"))
    })?;

    if let Err(err) = configure_nvmet_export(&paths.nvmet_root, &subsys_nqn, &fabric_ip, allowed_hostnqn) {
        teardown_nvmet_configfs(&paths.nvmet_root);
        let _ = (env.run)(&[MODPROBE, "-r", "brd"]);
        return Err(err);
    }

    if let Err(err) = (|| -> std::io::Result<()> {
        fs::create_dir_all(&paths.cluster_run_dir)?;
        let _ = fs::set_permissions(&paths.cluster_run_dir, fs::Permissions::from_mode(0o755));
        let marker = paths.cluster_run_dir.join("ram-export-gib");
        fs::write(&marker, format!("{gib}\n"))?;
        let _ = fs::set_permissions(&marker, fs::Permissions::from_mode(0o644));
        Ok(())
    })() {
        teardown_nvmet_configfs(&paths.nvmet_root);
        let _ = (env.run)(&[MODPROBE, "-r", "brd"]);
        return Err(HelperError::from(err));
    }
    Ok(())
}

/// Lock an active local `nvmet-tcp` RAM export down to a single exclusive initiator `hostnqn`,
/// setting `attr_allow_any_host = "0"` and replacing any previous `allowed_hosts/*` links when unused.
pub(crate) fn cluster_ram_allow_host(hostnqn: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    if !is_valid_host_nqn(hostnqn) {
        return Err(HelperError::Refused(format!(
            "invalid NVMe host NQN {hostnqn:?} (expected {MIN_HOST_NQN_LEN}..={MAX_HOST_NQN_LEN} chars of [A-Za-z0-9.:_-])"
        )));
    }
    let fabric_ip = active_bridge_ipv4(env).ok_or_else(|| {
        HelperError::Refused(format!(
            "{CLUSTER_BRIDGE} is not up with a valid 10.240.x.y IPv4 address (enable Thunderbolt fabric first)"
        ))
    })?;
    let subsys_nqn = nvme_ram_nqn_for_ip(&fabric_ip)
        .ok_or_else(|| HelperError::Refused(format!("cannot derive NVMe NQN from cluster IP {fabric_ip:?}")))?;
    let paths = ClusterPaths::from_env(env);
    if has_active_nvme_tcp_client(&paths.proc_net_tcp) {
        return Err(HelperError::Failed(
            "refusing to modify/unexport RAM pool while a remote peer is actively connected on port 4420 — detach the peer first"
                .to_owned(),
        ));
    }
    let subsys_dir = paths.nvmet_root.join("subsystems").join(&subsys_nqn);
    if !subsys_dir.is_dir() {
        return Err(HelperError::Failed(format!("no active local RAM export subsystem {subsys_nqn} to restrict")));
    }

    fs::write(subsys_dir.join("attr_allow_any_host"), "0")?;
    let allowed_dir = subsys_dir.join("allowed_hosts");
    let hosts_root = paths.nvmet_root.join("hosts");
    if let Ok(entries) = fs::read_dir(&allowed_dir) {
        for entry in entries.flatten() {
            let old_name = entry.file_name();
            let _ = fs::remove_file(entry.path());
            if old_name.to_str() != Some(hostnqn) {
                let _ = fs::remove_dir(hosts_root.join(old_name));
            }
        }
    }
    let host_dir = hosts_root.join(hostnqn);
    fs::create_dir_all(&host_dir)?;
    fs::create_dir_all(&allowed_dir)?;
    let allowed_link = allowed_dir.join(hostnqn);
    if allowed_link.symlink_metadata().is_ok() {
        let _ = fs::remove_file(&allowed_link);
    }
    symlink(&host_dir, &allowed_link)?;
    Ok(())
}

/// Tear down the local `nvmet-tcp` remote RAM target and unload `brd` to release RAM immediately.
/// Refuses teardown while a remote peer is actively connected on port 4420 or `/dev/ram0` is busy.
pub(crate) fn cluster_ram_unexport(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let paths = ClusterPaths::from_env(env);
    if has_active_nvme_tcp_client(&paths.proc_net_tcp) {
        return Err(HelperError::Failed(
            "refusing to modify/unexport RAM pool while a remote peer is actively connected on port 4420 — detach the peer first"
                .to_owned(),
        ));
    }
    teardown_nvmet_configfs(&paths.nvmet_root);
    let rc_rm_brd = (env.run)(&[MODPROBE, "-r", "brd"]);
    if rc_rm_brd != 0 && env.dev_dir.join("ram0").exists() {
        return Err(HelperError::Failed(
            "cannot unload brd while /dev/ram0 is still in use (detach active peer RAM swap first)".to_owned(),
        ));
    }
    let _ = fs::remove_file(paths.cluster_run_dir.join("ram-export-gib"));
    Ok(())
}

fn rollback_inactive_ram_attach(
    paths: &ClusterPaths,
    env: &mut Environment<'_>,
    mapper_name: &str,
    dev_path: &str,
    subsys_nqn: &str,
) {
    if matches!(is_ram_swap_active(paths, &env.dev_dir, mapper_name, Some(dev_path)), Ok(false)) {
        let _ = (env.run)(&[CRYPTSETUP, "close", mapper_name]);
        let _ = (env.run)(&[NVME, "disconnect", "-n", subsys_nqn]);
    }
}

/// Attach a remote peer's `nvmet-tcp` RAM pool strictly inside `10.240.x.y:4420`, wrap it in an
/// ephemeral random-key `AES-256-XTS` `dm-crypt` mapper (`/dev/mapper/ndram-crypt-<oct3>-<oct4>`),
/// format it with `mkswap`, and activate it as high-priority tiered RAM swap (`swapon -p 100`).
pub(crate) fn cluster_ram_attach(ip: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (Some(subsys_nqn), Some(swap_label), Some(mapper_name)) =
        (nvme_ram_nqn_for_ip(ip), nvme_ram_swap_label_for_ip(ip), nvme_ram_mapper_name_for_ip(ip))
    else {
        return Err(HelperError::Refused(format!(
            "refusing non-cluster RAM pool IP {ip:?} (must be strictly 10.240.<1..254>.<1..254>)"
        )));
    };
    if active_bridge_ipv4(env).as_deref() == Some(ip) {
        return Err(HelperError::Refused("refusing to attach this machine's own RAM export".to_owned()));
    }

    let paths = ClusterPaths::from_env(env);
    if (env.run)(&[MODPROBE, "nvme-tcp"]) != 0 {
        return Err(HelperError::Failed("failed to load nvme-tcp kernel module".to_owned()));
    }
    let port_str = DEFAULT_NVME_PORT.to_string();
    let rc_conn = (env.run)(&[
        NVME,
        "connect",
        "-t",
        "tcp",
        "-n",
        &subsys_nqn,
        "-a",
        ip,
        "-s",
        &port_str,
        "--ctrl-loss-tmo=15",
        "--fast-io-fail-tmo=5",
        "--reconnect-delay=2",
    ]);
    if rc_conn != 0 {
        return Err(HelperError::Failed(format!("nvme connect to {ip}:{port_str} ({subsys_nqn}) failed ({rc_conn})")));
    }

    let require_exists = !env.is_test_mock();
    let mut found_dev = find_nvme_ram_device(&paths.sys_nvme, &subsys_nqn, ip, require_exists);
    if require_exists && found_dev.is_none() {
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(50));
            found_dev = find_nvme_ram_device(&paths.sys_nvme, &subsys_nqn, ip, true);
            if found_dev.is_some() {
                break;
            }
        }
    }
    let dev_path = found_dev.ok_or_else(|| {
        let _ = (env.run)(&[NVME, "disconnect", "-n", &subsys_nqn]);
        HelperError::Failed(format!("could not locate attached /dev/nvme* block device for {subsys_nqn} at {ip}"))
    })?;

    // Close any stale mapper before opening a fresh ephemeral random-key AES-256-XTS dm-crypt layer.
    if env.dev_dir.join("mapper").join(&mapper_name).exists() {
        let _ = (env.run)(&[CRYPTSETUP, "close", &mapper_name]);
    }
    let rc_crypt = (env.run)(&[
        CRYPTSETUP,
        "open",
        "--type",
        "plain",
        "--cipher",
        "aes-xts-plain64",
        "--key-size",
        "512",
        "--key-file",
        "/dev/urandom",
        &dev_path,
        &mapper_name,
    ]);
    if rc_crypt != 0 {
        let _ = (env.run)(&[NVME, "disconnect", "-n", &subsys_nqn]);
        return Err(HelperError::Failed(format!(
            "cryptsetup open failed on {dev_path} ({mapper_name}, exit {rc_crypt})"
        )));
    }

    let mapper_dev = format!("/dev/mapper/{mapper_name}");
    if (env.run)(&[MKSWAP, "-L", &swap_label, &mapper_dev]) != 0 {
        rollback_inactive_ram_attach(&paths, env, &mapper_name, &dev_path, &subsys_nqn);
        return Err(HelperError::Failed(format!("mkswap failed on {mapper_dev}")));
    }
    if (env.run)(&[SWAPON, "-p", "100", &mapper_dev]) != 0 {
        rollback_inactive_ram_attach(&paths, env, &mapper_name, &dev_path, &subsys_nqn);
        return Err(HelperError::Failed(format!("swapon -p 100 failed on {mapper_dev}")));
    }

    if let Err(err) = (|| -> std::io::Result<()> {
        fs::create_dir_all(&paths.cluster_run_dir)?;
        let _ = fs::set_permissions(&paths.cluster_run_dir, fs::Permissions::from_mode(0o755));
        let rec = paths.cluster_run_dir.join(format!("ram-attach-{ip}.dev"));
        fs::write(&rec, format!("{dev_path}\n{mapper_name}\n"))?;
        let _ = fs::set_permissions(&rec, fs::Permissions::from_mode(0o644));
        Ok(())
    })() {
        let rc_off = (env.run)(&[SWAPOFF, &mapper_dev]);
        if rc_off == 0 {
            let _ = (env.run)(&[CRYPTSETUP, "close", &mapper_name]);
            let _ = (env.run)(&[NVME, "disconnect", "-n", &subsys_nqn]);
        } else {
            rollback_inactive_ram_attach(&paths, env, &mapper_name, &dev_path, &subsys_nqn);
        }
        return Err(HelperError::from(err));
    }
    Ok(())
}

/// Deactivate high-priority tiered RAM swap (`swapoff`), close the ephemeral `dm-crypt` mapper,
/// and disconnect ONLY this peer's `nvme-tcp` subsystem (`neodesk-ram-<oct3>-<oct4>`), preserving
/// any other linked nodes' active RAM tiers.
///
/// Safety invariant (never corrupt running processes): if `swapoff` returns non-zero, `/proc/swaps`
/// MUST be read and MUST explicitly prove that neither `/dev/mapper/ndram-crypt-<oct3>-<oct4>`,
/// any matching `/dev/dm-*`, nor the backing `/dev/nvme*` is still listed as an active swap entry
/// before calling `cryptsetup close` or `nvme disconnect`. Fails closed if `/proc/swaps` cannot be read.
pub(crate) fn cluster_ram_detach(ip: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (Some(subsys_nqn), Some(default_mapper)) = (nvme_ram_nqn_for_ip(ip), nvme_ram_mapper_name_for_ip(ip)) else {
        return Err(HelperError::Refused(format!(
            "refusing non-cluster RAM pool IP {ip:?} (must be strictly 10.240.<1..254>.<1..254>)"
        )));
    };
    let paths = ClusterPaths::from_env(env);
    let rec = paths.cluster_run_dir.join(format!("ram-attach-{ip}.dev"));
    let (recorded_backing, recorded_mapper) =
        fs::read_to_string(&rec).ok().map_or((None, None), |raw| parse_ram_attach_record(&raw));
    let mapper_name = recorded_mapper.unwrap_or(default_mapper);
    let mapper_dev = format!("/dev/mapper/{mapper_name}");
    let raw_dev =
        recorded_backing.or_else(|| find_nvme_ram_device(&paths.sys_nvme, &subsys_nqn, ip, !env.is_test_mock()));

    let rc_off = (env.run)(&[SWAPOFF, &mapper_dev]);
    if rc_off != 0 {
        // Fallback for legacy pre-dm-crypt attachments that enabled swap directly on `/dev/nvme*`.
        if let Some(ref raw_path) = raw_dev {
            let rc_raw = (env.run)(&[SWAPOFF, raw_path]);
            if rc_raw != 0 {
                let _ = writeln!(
                    std::io::stderr(),
                    "neodesk-helper: warning: fallback swapoff {raw_path} returned {rc_raw}"
                );
            }
        }
        match is_ram_swap_active(&paths, &env.dev_dir, &mapper_name, raw_dev.as_deref()) {
            Ok(false) => {
                let _ = writeln!(
                    std::io::stderr(),
                    "neodesk-helper: warning: swapoff {mapper_dev} returned {rc_off}, but /proc/swaps confirms swap is inactive; continuing detach"
                );
            }
            Ok(true) | Err(_) => {
                return Err(HelperError::Failed(
                    "swapoff failed while remote RAM swap is still active in /proc/swaps — refusing to disconnect NVMe and corrupt running processes"
                        .to_owned(),
                ));
            }
        }
    }

    let rc_close = (env.run)(&[CRYPTSETUP, "close", &mapper_name]);
    if rc_close != 0 {
        let _ = writeln!(
            std::io::stderr(),
            "neodesk-helper: warning: cryptsetup close {mapper_name} returned {rc_close}; continuing disconnect"
        );
    }

    let rc_disc = (env.run)(&[NVME, "disconnect", "-n", &subsys_nqn]);
    let _ = fs::remove_file(&rec);
    if rc_disc != 0 {
        return Err(HelperError::Failed(format!("nvme disconnect -n {subsys_nqn} failed ({rc_disc})")));
    }
    Ok(())
}

#[cfg(test)]
fn sccache_test_mock_token(args: &[&str]) -> &'static str {
    match args.get(1).copied() {
        Some("generate-jwt-hs256-key") => "mock_jwt_hs256_secret_key_0123456789abcdef",
        Some("generate-shared-token") => "mock_shared_client_token_0123456789abcdef",
        _ => "mock.jwt.minted_worker_token",
    }
}

fn run_sccache_auth(args: &[&str], env: &mut Environment<'_>) -> Result<String, HelperError> {
    #[cfg(test)]
    if env.is_test_mock() {
        let mut cmd_line = Vec::with_capacity(args.len() + 1);
        cmd_line.push(SCCACHE_DIST);
        cmd_line.extend_from_slice(args);
        let rc = (env.run)(&cmd_line);
        if rc != 0 {
            return Err(HelperError::Failed(format!("sccache-dist auth failed ({rc})")));
        }
        return Ok(sccache_test_mock_token(args).to_owned());
    }
    #[cfg(not(test))]
    let _ = env;
    let out = Command::new(SCCACHE_DIST)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| HelperError::Failed(format!("spawn {SCCACHE_DIST}: {err}")))?;
    if !out.status.success() {
        return Err(HelperError::Failed(format!(
            "sccache-dist auth failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let token = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !valid_token_value(&token) {
        return Err(HelperError::Failed("sccache-dist auth produced an invalid or empty token".to_owned()));
    }
    Ok(token)
}

fn parse_worker_stdin_tokens(raw: &str) -> (Option<String>, Option<String>) {
    let mut server_jwt: Option<String> = None;
    let mut client_tok: Option<String> = None;
    let lines: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return (None, None);
    }
    for line in &lines {
        if let Some(val) = line.strip_prefix("server_jwt_token=") {
            server_jwt = Some(val.trim().to_owned());
        } else if let Some(val) = line.strip_prefix("client_token=") {
            client_tok = Some(val.trim().to_owned());
        }
    }
    if server_jwt.is_none() && lines.len() == 1 && !lines[0].contains('=') {
        server_jwt = Some(lines[0].to_owned());
    }
    (server_jwt, client_tok)
}

fn existing_coordinator_client_token(
    scheduler_conf: &Path,
    client_token_path: &Path,
    scheduler_addr: &str,
) -> Option<String> {
    let conf = fs::read_to_string(scheduler_conf).ok()?;
    let expected_addr = format!("public_addr = \"{scheduler_addr}\"");
    if !conf.lines().any(|line| line.trim() == expected_addr) {
        return None;
    }
    if !conf.lines().any(|line| line.trim_start().starts_with("secret_key = \"")) {
        return None;
    }
    let token = fs::read_to_string(client_token_path).ok()?.trim().to_owned();
    if !valid_token_value(&token) {
        return None;
    }
    let expected_token_line = format!("token = \"{token}\"");
    if !conf.lines().any(|line| line.trim() == expected_token_line) {
        return None;
    }
    Some(token)
}

fn start_transient_sccache_unit(
    unit_name: &str,
    description: &str,
    subcommand: &str,
    config_path: &Path,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    let unit_arg = format!("--unit={unit_name}");
    let desc_arg = format!("--description={description}");
    let conf_str = config_path.to_string_lossy().into_owned();
    let rc = (env.run)(&[
        SYSTEMD_RUN,
        &unit_arg,
        &desc_arg,
        "--property=Environment=SCCACHE_NO_DAEMON=1",
        "--property=Restart=on-failure",
        "--property=RestartSec=2",
        SCCACHE_DIST,
        subcommand,
        "--config",
        &conf_str,
    ]);
    if rc != 0 {
        return Err(HelperError::Failed(format!("failed to start {unit_name} via systemd-run ({rc})")));
    }
    Ok(())
}

/// Start the `sccache-dist` distributed compilation pool strictly on `nd-cluster0` (`10.240.x.y`).
///
/// - `role == "coordinator"`: generates (or reuses on restart when `public_addr` matches) HS256 JWT
///   secret key + client shared token via `/usr/bin/sccache-dist auth`, writes root-only `0600`
///   `scheduler.conf`, `server.conf`, and `client.token` strictly inside `0700`
///   `/run/neodesk-sccache/`, starts transient `SCCACHE_NO_DAEMON=1` units
///   `neodesk-sccache-scheduler` and `neodesk-sccache-server`, and returns `Ok(Some(client_token))`
///   for stdout delivery to the authenticated caller (never writing into `$HOME` or `/run/user/`).
/// - `role == "worker"`: reads the signed server JWT token (and optional client token) from stdin
///   (never argv), writes root-only `0600` `/run/neodesk-sccache/server.conf`, starts
///   `neodesk-sccache-server`, and returns `Ok(None)`.
#[allow(clippy::too_many_lines)] // full validated coordinator/worker sccache-dist provisioning
pub(crate) fn cluster_build_up(
    role: &str,
    scheduler_ip: &str,
    local_ip: &str,
    env: &mut Environment<'_>,
) -> Result<Option<String>, HelperError> {
    if !matches!(role, "coordinator" | "worker") {
        return Err(HelperError::Refused(format!("invalid build pool role {role:?} (expected coordinator or worker)")));
    }
    if !is_valid_cluster_ip(scheduler_ip) {
        return Err(HelperError::Refused(format!(
            "refusing non-cluster scheduler IP {scheduler_ip:?} (must be strictly 10.240.<1..254>.<1..254>)"
        )));
    }
    if !is_valid_cluster_ip(local_ip) {
        return Err(HelperError::Refused(format!(
            "refusing non-cluster local IP {local_ip:?} (must be strictly 10.240.<1..254>.<1..254>)"
        )));
    }

    let paths = ClusterPaths::from_env(env);
    fs::create_dir_all(&paths.sccache_run_dir)?;
    fs::set_permissions(&paths.sccache_run_dir, fs::Permissions::from_mode(0o700))?;
    let toolchains_dir = paths.sccache_cache_dir.join("toolchains");
    let build_dir = paths.sccache_cache_dir.join("build");
    fs::create_dir_all(&toolchains_dir)?;
    fs::create_dir_all(&build_dir)?;

    let scheduler_conf = paths.sccache_run_dir.join("scheduler.conf");
    let client_token_path = paths.sccache_run_dir.join("client.token");
    let server_conf = paths.sccache_run_dir.join("server.conf");
    let scheduler_addr = format!("{scheduler_ip}:{DEFAULT_SCCACHE_SCHEDULER_PORT}");
    let local_server_addr = format!("{local_ip}:{DEFAULT_SCCACHE_SERVER_PORT}");

    let (server_jwt, returned_client_token) = if role == "coordinator" {
        let client_token = if let Some(existing_tok) =
            existing_coordinator_client_token(&scheduler_conf, &client_token_path, &scheduler_addr)
        {
            fs::set_permissions(&scheduler_conf, fs::Permissions::from_mode(0o600))?;
            fs::set_permissions(&client_token_path, fs::Permissions::from_mode(0o600))?;
            existing_tok
        } else {
            let jwt_key = run_sccache_auth(
                &["auth", "generate-jwt-hs256-key"], // gitleaks:allow (sccache-dist CLI subcommand name)
                env,
            )?;
            let fresh_client_token = run_sccache_auth(&["auth", "generate-shared-token"], env)?;
            let sched_body = format!(
                "# NeoDesk Cluster sccache-dist scheduler (0600, strictly on nd-cluster0).\n\
                     public_addr = \"{scheduler_addr}\"\n\
                     \n\
                     [client_auth]\n\
                     type = \"token\"\n\
                     token = \"{fresh_client_token}\"\n\
                     \n\
                     [server_auth]\n\
                     type = \"jwt_hs256\"\n\
                     secret_key = \"{jwt_key}\"\n"
            );
            write_secret_file_0600(&scheduler_conf, &sched_body)?;
            write_secret_file_0600(&client_token_path, &format!("{fresh_client_token}\n"))?;
            fresh_client_token
        };
        let sched_conf_str = scheduler_conf.to_string_lossy().into_owned();
        let server_jwt = run_sccache_auth(
            &["auth", "generate-jwt-hs256-server-token", "--server", &local_server_addr, "--config", &sched_conf_str],
            env,
        )?;
        (server_jwt, Some(client_token))
    } else {
        let stdin_raw = read_stdin_payload(env)?;
        let (stdin_jwt, stdin_client) = parse_worker_stdin_tokens(&stdin_raw);
        let server_jwt = if let Some(tok) = stdin_jwt {
            if !valid_token_value(&tok) {
                return Err(HelperError::Refused("invalid server JWT token supplied on stdin".to_owned()));
            }
            tok
        } else if scheduler_conf.is_file() {
            let sched_conf_str = scheduler_conf.to_string_lossy().into_owned();
            run_sccache_auth(
                &[
                    "auth",
                    "generate-jwt-hs256-server-token",
                    "--server",
                    &local_server_addr,
                    "--config",
                    &sched_conf_str,
                ],
                env,
            )?
        } else {
            return Err(HelperError::Refused(
                "worker mode requires signed server JWT token via stdin (obtain from coordinator RPC)".to_owned(),
            ));
        };
        if let Some(ref ctok) = stdin_client
            && !valid_token_value(ctok)
        {
            return Err(HelperError::Refused("invalid client token supplied on stdin".to_owned()));
        }
        (server_jwt, None)
    };

    let server_body = format!(
        "# NeoDesk Cluster sccache-dist build server (0600, strictly on nd-cluster0).\n\
         cache_dir = \"{}\"\n\
         toolchain_cache_size = 5368709120\n\
         public_addr = \"{local_server_addr}\"\n\
         scheduler_url = \"http://{scheduler_addr}\"\n\
         \n\
         [builder]\n\
         type = \"overlay\"\n\
         build_dir = \"{}\"\n\
         bwrap_path = \"{BWRAP}\"\n\
         \n\
         [scheduler_auth]\n\
         type = \"jwt_token\"\n\
         token = \"{server_jwt}\"\n",
        toolchains_dir.display(),
        build_dir.display(),
    );
    write_secret_file_0600(&server_conf, &server_body)?;

    // Stop any previous transient build units cleanly before starting fresh ones.
    let sched_svc = format!("{SCCACHE_SCHEDULER_UNIT}.service");
    let srv_svc = format!("{SCCACHE_SERVER_UNIT}.service");
    let _ = (env.run)(&[SYSTEMCTL, "stop", &srv_svc]);
    if role == "coordinator" {
        let _ = (env.run)(&[SYSTEMCTL, "stop", &sched_svc]);
        let _ = (env.run)(&[SYSTEMCTL, "reset-failed", &sched_svc, &srv_svc]);
        start_transient_sccache_unit(
            SCCACHE_SCHEDULER_UNIT,
            "NeoDesk Cluster sccache-dist Scheduler",
            "scheduler",
            &scheduler_conf,
            env,
        )?;
    } else {
        let _ = (env.run)(&[SYSTEMCTL, "reset-failed", &srv_svc]);
    }
    start_transient_sccache_unit(
        SCCACHE_SERVER_UNIT,
        "NeoDesk Cluster sccache-dist Build Server",
        "server",
        &server_conf,
        env,
    )?;

    // Write non-secret build pool status metadata so `ClusterNodeInfo::probe_local` reports live slots.
    fs::create_dir_all(&paths.cluster_run_dir)?;
    let _ = fs::set_permissions(&paths.cluster_run_dir, fs::Permissions::from_mode(0o755));
    let slots = cpu_cores_count();
    let status_json = format!(
        "{{\n  \"role\": \"{role}\",\n  \"scheduler\": \"{scheduler_addr}\",\n  \"local_server\": \"{local_server_addr}\",\n  \"build_slots\": {slots}\n}}\n"
    );
    let status_path = paths.cluster_run_dir.join("build-pool.json");
    fs::write(&status_path, status_json)?;
    let _ = fs::set_permissions(&status_path, fs::Permissions::from_mode(0o644));
    Ok(returned_client_token)
}

/// Stop all `sccache-dist` transient cluster build units and securely purge root-only runtime secrets
/// (forcing fresh JWT secret & client token rotation on the next coordinator bring-up).
pub(crate) fn cluster_build_down(env: &mut Environment<'_>) {
    let paths = ClusterPaths::from_env(env);
    let sched_svc = format!("{SCCACHE_SCHEDULER_UNIT}.service");
    let srv_svc = format!("{SCCACHE_SERVER_UNIT}.service");
    let _ = (env.run)(&[SYSTEMCTL, "stop", &srv_svc]);
    let _ = (env.run)(&[SYSTEMCTL, "stop", &sched_svc]);
    let _ = (env.run)(&[SYSTEMCTL, "reset-failed", &sched_svc, &srv_svc]);

    for fname in ["scheduler.conf", "server.conf", "jwt-secret.key", "client.token"] {
        let _ = fs::remove_file(paths.sccache_run_dir.join(fname));
    }
    let _ = fs::remove_file(paths.cluster_run_dir.join("build-pool.json"));
}

/// Mint a signed HS256 JWT server token for `worker_ip` (`10.240.x.y`) using the active coordinator
/// `/run/neodesk-sccache/scheduler.conf`.
pub(crate) fn cluster_build_token(worker_ip: &str, env: &mut Environment<'_>) -> Result<String, HelperError> {
    if !is_valid_cluster_ip(worker_ip) {
        return Err(HelperError::Refused(format!(
            "refusing non-cluster worker IP {worker_ip:?} (must be strictly 10.240.<1..254>.<1..254>)"
        )));
    }
    let paths = ClusterPaths::from_env(env);
    let scheduler_conf = paths.sccache_run_dir.join("scheduler.conf");
    if !scheduler_conf.is_file() {
        return Err(HelperError::Failed("sccache-dist coordinator scheduler.conf is not active".to_owned()));
    }
    let server_addr = format!("{worker_ip}:{DEFAULT_SCCACHE_SERVER_PORT}");
    let conf_str = scheduler_conf.to_string_lossy().into_owned();
    run_sccache_auth(&["auth", "generate-jwt-hs256-server-token", "--server", &server_addr, "--config", &conf_str], env)
}

/// Mint a signed HS256 JWT server token AND read the active shared `client.token` for `worker_ip`
/// (`10.240.x.y`) from root-only `/run/neodesk-sccache/`.
pub(crate) fn cluster_build_worker_creds(
    worker_ip: &str,
    env: &mut Environment<'_>,
) -> Result<(String, String), HelperError> {
    let server_jwt = cluster_build_token(worker_ip, env)?;
    let paths = ClusterPaths::from_env(env);
    let client_token_path = paths.sccache_run_dir.join("client.token");
    let client_token = fs::read_to_string(&client_token_path)
        .map_err(|_| HelperError::Failed("sccache-dist coordinator client.token is not active".to_owned()))?
        .trim()
        .to_owned();
    if !valid_token_value(&client_token) {
        return Err(HelperError::Failed("sccache-dist coordinator client.token is invalid or empty".to_owned()));
    }
    Ok((server_jwt, client_token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EXIT_FAILED, EXIT_OK, EXIT_REFUSED, run_with};

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn cluster_fabric_uses_dedicated_firewall_zone_without_ip_forward_and_reuses_saved_cidr() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let zone_exists = std::cell::Cell::new(false);
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            if argv.first() == Some(&FIREWALL_CMD) && argv.contains(&"--info-zone=neodesk-cluster") {
                return i32::from(!zone_exists.get());
            }
            if argv.first() == Some(&FIREWALL_CMD) && argv.contains(&"--reload") {
                zone_exists.set(true);
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::create_dir_all(env.sys_net.join("thunderbolt0/device")).expect("tb0");
        fs::create_dir_all(env.sys_net.join("thunderbolt1/device")).expect("tb1");

        // `cluster-fabric-auto` is strictly a no-op when Cluster mode is Off (marker absent).
        assert_eq!(run_with(&words(&["cluster-fabric-auto"]), &mut env), EXIT_OK);
        assert!(calls.borrow().is_empty(), "auto hotplug must never run when Cluster mode is Off");

        // Refuses non-10.240/16 CIDRs cleanly.
        assert_eq!(run_with(&words(&["cluster-fabric-up", "192.168.1.5/24"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["cluster-fabric-up", "0.0.0.0/16"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // Brings up STP bridge + jumbo MTU + enslaves both daisy-chain ports + configures ONLY
        // dedicated `neodesk-cluster` firewalld zone with exact 6 cluster ports (NO ip_forward, NO trusted).
        assert_eq!(run_with(&words(&["cluster-fabric-up", "10.240.12.34/16"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert!(invoked.iter().any(|c| c.contains(&"bridge".to_owned()) && c.contains(&"stp_state".to_owned())));
        assert!(invoked.iter().any(|c| c.contains(&"thunderbolt0".to_owned()) && c.contains(&"65520".to_owned())));
        assert!(invoked.iter().any(|c| c.contains(&"thunderbolt1".to_owned()) && c.contains(&"65520".to_owned())));
        assert!(
            !invoked.iter().any(|c| c.iter().any(|a| a.contains("sysctl") || a.contains("ip_forward"))),
            "L2 bridge must never enable L3 ip_forward=1"
        );
        assert!(
            !invoked.iter().any(|c| c.contains(&"--zone=trusted".to_owned())),
            "cluster-fabric-up must never use the unrestricted trusted zone"
        );
        assert!(invoked.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && c.contains(&"--permanent".to_owned())
                && c.contains(&"--new-zone=neodesk-cluster".to_owned())
        }));
        assert!(invoked.iter().any(|c| *c == words(&[FIREWALL_CMD, "--reload"])));
        for port in ["44710/tcp", "44711/udp", "4420/tcp", "50052/tcp", "10501/tcp", "10600/tcp"] {
            let add_arg = format!("--add-port={port}");
            assert!(
                invoked.iter().any(|c| {
                    c.first().map(String::as_str) == Some(FIREWALL_CMD)
                        && c.contains(&"--zone=neodesk-cluster".to_owned())
                        && c.contains(&add_arg)
                }),
                "missing cluster port {port} on neodesk-cluster zone"
            );
        }
        // Every `--add-port` invocation must strictly target `--zone=neodesk-cluster` (never default/public zone!).
        for c in invoked.iter().filter(|c| c.iter().any(|a| a.starts_with("--add-port="))) {
            assert!(c.contains(&"--zone=neodesk-cluster".to_owned()), "port added outside neodesk-cluster: {c:?}");
        }
        let perm_iface_idx = invoked
            .iter()
            .position(|c| {
                c.first().map(String::as_str) == Some(FIREWALL_CMD)
                    && c.contains(&"--permanent".to_owned())
                    && c.contains(&"--zone=neodesk-cluster".to_owned())
                    && c.contains(&format!("--change-interface={CLUSTER_BRIDGE}"))
            })
            .expect("permanent nd-cluster0 zone binding missing (#509)");
        let reload_idx = invoked.iter().position(|c| *c == words(&[FIREWALL_CMD, "--reload"])).expect("reload");
        assert!(perm_iface_idx < reload_idx, "permanent interface binding must happen before firewalld --reload");
        assert!(invoked.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && !c.contains(&"--permanent".to_owned())
                && c.contains(&"--zone=neodesk-cluster".to_owned())
                && c.contains(&format!("--change-interface={CLUSTER_BRIDGE}"))
        }));
        drop(invoked);

        // L4 + L5: `cluster-fabric-auto` reuses the saved CIDR from `/etc/neodesk/cluster-enabled`
        // instead of recomputing a different IP from `/etc/machine-id`, skips `--reload` once zone
        // exists, persists permanent `nd-cluster0` binding, and succeeds even when `/etc/neodesk`
        // is mounted strictly read-only (`ProtectSystem=strict`).
        calls.borrow_mut().clear();
        fs::create_dir_all(dir.path().join("etc")).expect("etc");
        fs::write(dir.path().join("etc/machine-id"), "completely-different-machine-id\n").expect("mid");
        let neodesk_etc = dir.path().join("etc/neodesk");
        let marker = neodesk_etc.join("cluster-enabled");
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o444)).expect("ro marker");
        fs::set_permissions(&neodesk_etc, fs::Permissions::from_mode(0o555)).expect("ro etc/neodesk");
        let auto_rc = run_with(&words(&["cluster-fabric-auto"]), &mut env);
        fs::set_permissions(&neodesk_etc, fs::Permissions::from_mode(0o755)).expect("rw etc/neodesk");
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).expect("rw marker");
        assert_eq!(auto_rc, EXIT_OK);
        let auto_calls = calls.borrow();
        assert!(auto_calls.iter().any(|c| c.contains(&"10.240.12.34/16".to_owned())));
        assert!(!auto_calls.iter().any(|c| c.contains(&"--reload".to_owned())));
        assert!(auto_calls.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && c.contains(&"--permanent".to_owned())
                && c.contains(&"--zone=neodesk-cluster".to_owned())
                && c.contains(&format!("--change-interface={CLUSTER_BRIDGE}"))
        }));
    }

    #[test]
    fn cluster_fabric_down_detaches_ram_and_unexports_before_deleting_bridge() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::create_dir_all(env.sys_net.join("thunderbolt0/device")).expect("tb0");
        fs::create_dir_all(dir.path().join("proc/net")).expect("proc/net");
        fs::write(
            dir.path().join("proc/net/tcp"),
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
        )
        .expect("idle proc/net/tcp");
        fs::create_dir_all(dir.path().join("etc/neodesk")).expect("etc");
        fs::write(dir.path().join("etc/neodesk/cluster-enabled"), "10.240.12.34/16\n").expect("marker");
        let run_dir = dir.path().join("run/neodesk-cluster");
        fs::create_dir_all(&run_dir).expect("run dir");
        fs::write(run_dir.join("ram-attach-10.240.44.55.dev"), "/dev/nvme2n1\nndram-crypt-44-55\n")
            .expect("attach rec");
        fs::write(run_dir.join("ram-export-gib"), "4\n").expect("export rec");

        // H6: Detaches active remote RAM tiers and unexports local RAM BEFORE deleting `nd-cluster0`,
        // and removes `nd-cluster0` from both `neodesk-cluster` and legacy `trusted` zones.
        assert_eq!(run_with(&words(&["cluster-fabric-down"]), &mut env), EXIT_OK);
        let down_calls = calls.borrow();
        let swapoff_idx = down_calls
            .iter()
            .position(|c| *c == words(&[SWAPOFF, "/dev/mapper/ndram-crypt-44-55"]))
            .expect("swapoff before bridge delete");
        let crypt_close_idx = down_calls
            .iter()
            .position(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-44-55"]))
            .expect("cryptsetup close before bridge delete");
        let nvme_disc_idx = down_calls
            .iter()
            .position(|c| *c == words(&[NVME, "disconnect", "-n", "neodesk-ram-44-55"]))
            .expect("nvme disconnect before bridge delete");
        let brd_rm_idx = down_calls
            .iter()
            .position(|c| *c == words(&[MODPROBE, "-r", "brd"]))
            .expect("brd unexport before bridge delete");
        let bridge_del_idx = down_calls
            .iter()
            .position(|c| c.contains(&"delete".to_owned()) && c.contains(&CLUSTER_BRIDGE.to_owned()))
            .expect("bridge delete");
        assert!(swapoff_idx < crypt_close_idx && crypt_close_idx < nvme_disc_idx);
        assert!(nvme_disc_idx < bridge_del_idx && brd_rm_idx < bridge_del_idx);
        assert!(down_calls.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && !c.contains(&"--permanent".to_owned())
                && c.contains(&"--zone=neodesk-cluster".to_owned())
                && c.contains(&format!("--remove-interface={CLUSTER_BRIDGE}"))
        }));
        assert!(down_calls.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && c.contains(&"--permanent".to_owned())
                && c.contains(&"--zone=neodesk-cluster".to_owned())
                && c.contains(&format!("--remove-interface={CLUSTER_BRIDGE}"))
        }));
        assert!(down_calls.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && !c.contains(&"--permanent".to_owned())
                && c.contains(&"--zone=trusted".to_owned())
                && c.contains(&format!("--remove-interface={CLUSTER_BRIDGE}"))
        }));
        assert!(down_calls.iter().any(|c| {
            c.first().map(String::as_str) == Some(FIREWALL_CMD)
                && c.contains(&"--permanent".to_owned())
                && c.contains(&"--zone=trusted".to_owned())
                && c.contains(&format!("--remove-interface={CLUSTER_BRIDGE}"))
        }));
        assert!(!dir.path().join("etc/neodesk/cluster-enabled").exists());
        assert!(!run_dir.join("ram-attach-10.240.44.55.dev").exists());
        assert!(!run_dir.join("ram-export-gib").exists());
    }

    #[test]
    fn cluster_fabric_up_reports_bridge_and_enslave_failures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fail_target = std::cell::RefCell::new(String::from("thunderbolt0"));
        let mut run = |argv: &[&str]| {
            let needle = fail_target.borrow().clone();
            if argv.contains(&needle.as_str()) && argv.contains(&"master") {
                return 1;
            }
            if needle == "bridge-up" && argv.contains(&CLUSTER_BRIDGE) && argv.contains(&"mtu") {
                return 1;
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::create_dir_all(env.sys_net.join("thunderbolt0/device")).expect("tb0");

        // M11: when the only discovered Thunderbolt interface fails to enslave, return EXIT_FAILED.
        assert_eq!(run_with(&words(&["cluster-fabric-up", "10.240.12.34/16"]), &mut env), EXIT_FAILED);

        // When a second Thunderbolt port succeeds, fabric still comes up (with stderr warning for tb0).
        fs::create_dir_all(env.sys_net.join("thunderbolt1/device")).expect("tb1");
        assert_eq!(run_with(&words(&["cluster-fabric-up", "10.240.12.34/16"]), &mut env), EXIT_OK);

        // Bringing bridge link up failure is never silently swallowed.
        *fail_target.borrow_mut() = "bridge-up".to_owned();
        assert_eq!(run_with(&words(&["cluster-fabric-up", "10.240.12.34/16"]), &mut env), EXIT_FAILED);
    }

    #[test]
    fn cluster_fabric_up_fails_when_permanent_firewall_zone_binding_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut run = |argv: &[&str]| {
            if argv.first() == Some(&FIREWALL_CMD)
                && argv.contains(&"--permanent")
                && argv.contains(&"--zone=neodesk-cluster")
                && argv.contains(&"--change-interface=nd-cluster0")
            {
                return 1;
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::create_dir_all(env.sys_net.join("thunderbolt0/device")).expect("tb0");
        assert_eq!(run_with(&words(&["cluster-fabric-up", "10.240.12.34/16"]), &mut env), EXIT_FAILED);
    }

    #[test]
    fn cluster_lan_port_open_and_close_manage_runtime_only_control_port() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let fail_fw = std::cell::Cell::new(false);
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            i32::from(fail_fw.get())
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);

        // Extra arguments are refused cleanly without touching firewalld.
        assert_eq!(run_with(&words(&["cluster-lan-port-open", "4420"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["cluster-lan-port-close", "4420"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // Opens ONLY runtime `44710/tcp` on the default active zone (never `--permanent`).
        assert_eq!(run_with(&words(&["cluster-lan-port-open"]), &mut env), EXIT_OK);
        assert_eq!(*calls.borrow(), vec![words(&[FIREWALL_CMD, "--add-port=44710/tcp"])]);
        assert!(!calls.borrow().iter().any(|c| c.contains(&"--permanent".to_owned())));

        // Closes ONLY runtime `44710/tcp` on the default active zone.
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["cluster-lan-port-close"]), &mut env), EXIT_OK);
        assert_eq!(*calls.borrow(), vec![words(&[FIREWALL_CMD, "--remove-port=44710/tcp"])]);
        assert!(!calls.borrow().iter().any(|c| c.contains(&"--permanent".to_owned())));

        // Propagates firewall-cmd failures cleanly.
        fail_fw.set(true);
        assert_eq!(run_with(&words(&["cluster-lan-port-open"]), &mut env), EXIT_FAILED);
        assert_eq!(run_with(&words(&["cluster-lan-port-close"]), &mut env), EXIT_FAILED);
    }

    #[test]
    fn cluster_ram_export_enforces_bounds_exclusive_host_acl_brd_busy_and_rollback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let fail_brd_unload = std::cell::Cell::new(false);
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            if fail_brd_unload.get() && argv == [MODPROBE, "-r", "brd"] {
                return 1;
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        let host_a = "nqn.2014-08.org.nvmexpress:uuid:11111111-2222-3333-4444-555555555555";
        let host_b = "nqn.2014-08.org.nvmexpress:uuid:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

        // Simulate 16 GiB available RAM (`16 * 1024 * 1024 = 16777216` KiB -> max export = 8 GiB) and idle `/proc/net/tcp`.
        fs::create_dir_all(dir.path().join("proc/net")).expect("proc/net");
        fs::write(
            dir.path().join("proc/net/tcp"),
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
        )
        .expect("idle proc/net/tcp");
        fs::write(dir.path().join("proc/meminfo"), "MemTotal:       32768000 kB\nMemAvailable:   16777216 kB\n")
            .expect("meminfo");

        // B2: 1-arg export without `<allowed_hostnqn>` is unconditionally refused (never `attr_allow_any_host=1`).
        assert_eq!(run_with(&words(&["cluster-ram-export", "4"]), &mut env), EXIT_REFUSED);

        // Refuses invalid GiB bounds (0, 65, negative, non-numeric) without invoking modprobe.
        for bad in ["0", "65", "-4", "4;rm", "abc", ""] {
            assert_eq!(run_with(&words(&["cluster-ram-export", bad, host_a]), &mut env), EXIT_REFUSED, "{bad}");
        }
        // Refuses > 50% of available RAM (9 GiB > 8 GiB cap).
        assert_eq!(run_with(&words(&["cluster-ram-export", "9", host_a]), &mut env), EXIT_REFUSED);
        // Refuses when nd-cluster0 is not up.
        assert_eq!(run_with(&words(&["cluster-ram-export", "4", host_a]), &mut env), EXIT_REFUSED);

        // Refuses hostile/invalid allowed_hostnqn values before touching kernel state.
        let bridge_dir = env.sys_net.join(CLUSTER_BRIDGE);
        fs::create_dir_all(&bridge_dir).expect("bridge");
        fs::write(bridge_dir.join(".mock_ipv4"), "10.240.12.34\n").expect("tb ip");
        let too_long = "a".repeat(224);
        for bad_nqn in ["short", "../etc/passwd", "nqn.bad..path", "nqn.bad;cmd", "-leading-dash", too_long.as_str()] {
            assert_eq!(run_with(&words(&["cluster-ram-export", "4", bad_nqn]), &mut env), EXIT_REFUSED, "{bad_nqn}");
            assert_eq!(run_with(&words(&["cluster-ram-allow-host", bad_nqn]), &mut env), EXIT_REFUSED, "{bad_nqn}");
        }

        // Refuses when nd-cluster0 has a LAN / wildcard IP (never 0.0.0.0 or 192.168.x.y!).
        for bad_ip in ["0.0.0.0", "192.168.1.50", "127.0.0.1", "8.8.8.8"] {
            fs::write(bridge_dir.join(".mock_ipv4"), bad_ip).expect("mock ip");
            assert_eq!(run_with(&words(&["cluster-ram-export", "4", host_a]), &mut env), EXIT_REFUSED, "{bad_ip}");
        }
        assert!(calls.borrow().is_empty(), "refused RAM exports must never invoke kernel commands");

        // B2: Valid 8 GiB export with exclusive `allowed_hostnqn` sets `attr_allow_any_host = "0"`
        // and symlinks ONLY that host NQN into `allowed_hosts/`.
        fs::write(bridge_dir.join(".mock_ipv4"), "10.240.12.34\n").expect("tb ip");
        assert_eq!(run_with(&words(&["cluster-ram-export", "8", host_a]), &mut env), EXIT_OK);

        let invoked = calls.borrow();
        assert!(invoked.iter().any(|c| {
            c.first().map(String::as_str) == Some(MODPROBE)
                && c.contains(&"brd".to_owned())
                && c.contains(&"rd_size=8388608".to_owned())
        }));
        assert!(invoked.iter().any(|c| *c == words(&[MODPROBE, "nvmet"])));
        assert!(invoked.iter().any(|c| *c == words(&[MODPROBE, "nvmet-tcp"])));
        drop(invoked);

        let nvmet = dir.path().join("sys/kernel/config/nvmet");
        assert_eq!(fs::read_to_string(nvmet.join("subsystems/neodesk-ram-12-34/attr_allow_any_host")).unwrap(), "0");
        assert!(nvmet.join("hosts").join(host_a).is_dir());
        assert_eq!(
            fs::read_link(nvmet.join("subsystems/neodesk-ram-12-34/allowed_hosts").join(host_a)).unwrap(),
            nvmet.join("hosts").join(host_a)
        );
        assert_eq!(
            fs::read_to_string(nvmet.join("subsystems/neodesk-ram-12-34/namespaces/1/device_path")).unwrap(),
            "/dev/ram0"
        );
        assert_eq!(fs::read_to_string(nvmet.join("subsystems/neodesk-ram-12-34/namespaces/1/enable")).unwrap(), "1");
        assert_eq!(fs::read_to_string(nvmet.join("ports/1/addr_traddr")).unwrap(), "10.240.12.34");
        assert_eq!(fs::read_to_string(nvmet.join("ports/1/addr_trtype")).unwrap(), "tcp");
        assert_eq!(fs::read_to_string(nvmet.join("ports/1/addr_trsvcid")).unwrap(), "4420");
        assert!(nvmet.join("ports/1/subsystems/neodesk-ram-12-34").exists());
        assert_eq!(fs::read_to_string(dir.path().join("run/neodesk-cluster/ram-export-gib")).unwrap().trim(), "8");

        // `cluster-ram-allow-host` replaces the exclusive host ACL cleanly with strictly ONE host when unused.
        assert_eq!(run_with(&words(&["cluster-ram-allow-host", host_b]), &mut env), EXIT_OK);
        assert_eq!(fs::read_to_string(nvmet.join("subsystems/neodesk-ram-12-34/attr_allow_any_host")).unwrap(), "0");
        assert!(!nvmet.join("subsystems/neodesk-ram-12-34/allowed_hosts").join(host_a).exists());
        assert!(nvmet.join("subsystems/neodesk-ram-12-34/allowed_hosts").join(host_b).exists());

        // M7: If `modprobe -r brd` fails while `/dev/ram0` still exists (in use), fail loudly instead of silently resizing!
        calls.borrow_mut().clear();
        fs::create_dir_all(&env.dev_dir).expect("dev");
        fs::write(env.dev_dir.join("ram0"), "").expect("ram0");
        fail_brd_unload.set(true);
        assert_eq!(run_with(&words(&["cluster-ram-export", "4", host_a]), &mut env), EXIT_FAILED);
        assert!(
            !calls.borrow().iter().any(|c| c.contains(&"rd_nr=1".to_owned())),
            "must not load brd when existing /dev/ram0 could not be unloaded"
        );
        fail_brd_unload.set(false);
        let _ = fs::remove_file(env.dev_dir.join("ram0"));

        // M7: Mid-export configfs write failure cleanly rolls back configfs and unloads `brd`.
        calls.borrow_mut().clear();
        fs::create_dir_all(nvmet.join("ports/1/addr_traddr")).expect("dir blocks addr_traddr write");
        assert_eq!(run_with(&words(&["cluster-ram-export", "4", host_a]), &mut env), EXIT_FAILED);
        assert!(!nvmet.join("subsystems/neodesk-ram-12-34").exists());
        assert_eq!(calls.borrow().last(), Some(&words(&[MODPROBE, "-r", "brd"])));
        let _ = fs::remove_dir_all(nvmet.join("ports"));

        // Re-export with explicit host NQN succeeds and unexport cleans everything up.
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["cluster-ram-export", "4", host_b]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["cluster-ram-allow-host", host_a]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["cluster-ram-unexport"]), &mut env), EXIT_OK);
        assert!(!nvmet.join("ports/1/subsystems/neodesk-ram-12-34").exists());
        assert!(!nvmet.join("subsystems/neodesk-ram-12-34").exists());
        assert!(!nvmet.join("hosts").join(host_a).exists());
        assert!(!dir.path().join("run/neodesk-cluster/ram-export-gib").exists());
        assert!(calls.borrow().iter().any(|c| *c == words(&[MODPROBE, "-r", "brd"])));
    }

    #[test]
    fn cluster_ram_export_and_unexport_refuse_while_port_4420_client_established() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);

        fs::create_dir_all(dir.path().join("proc/net")).expect("proc/net");
        fs::write(dir.path().join("proc/meminfo"), "MemTotal:       32768000 kB\nMemAvailable:   16777216 kB\n")
            .expect("meminfo");
        let bridge_dir = env.sys_net.join(CLUSTER_BRIDGE);
        fs::create_dir_all(&bridge_dir).expect("bridge");
        fs::write(bridge_dir.join(".mock_ipv4"), "10.240.12.34\n").expect("tb ip");
        fs::create_dir_all(dir.path().join("etc/neodesk")).expect("etc/neodesk");
        fs::write(dir.path().join("etc/neodesk/cluster-enabled"), "10.240.12.34/16\n").expect("marker");

        // Fail CLOSED when `/proc/net/tcp` is missing or unreadable (never tear down RAM export blindly!).
        let proc_tcp = dir.path().join("proc/net/tcp");
        assert!(has_active_nvme_tcp_client(&proc_tcp), "missing /proc/net/tcp must fail closed (true)");
        assert_eq!(run_with(&words(&["cluster-ram-unexport"]), &mut env), EXIT_FAILED);
        assert!(calls.borrow().is_empty(), "unreadable /proc/net/tcp must block unexport before calling modprobe");

        // Only a LISTEN (0A) socket on port 4420 (0x1144) plus an ESTABLISHED (01) socket on port 44710 (0xAEAA):
        // must NOT be treated as an active NVMe-TCP client.
        let idle_tcp = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 220CF00A:1144 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 10001 1 0000000000000000 100 0 0 10 0\n\
   1: 220CF00A:AEAA 372CF00A:C123 01 00000000:00000000 00:00000000 00000000     0        0 10002 1 0000000000000000 20 4 30 10 -1\n";
        fs::write(&proc_tcp, idle_tcp).expect("idle proc/net/tcp");
        assert!(!has_active_nvme_tcp_client(&proc_tcp));

        let host_a = "nqn.2014-08.org.nvmexpress:uuid:11111111-2222-3333-4444-555555555555";
        let host_b = "nqn.2014-08.org.nvmexpress:uuid:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        assert_eq!(run_with(&words(&["cluster-ram-export", "8", host_a]), &mut env), EXIT_OK);

        // Now simulate an active ESTABLISHED (01) peer connected to local port 4420 (0x1144).
        let active_tcp = format!(
            "{idle_tcp}   2: 220CF00A:1144 372CF00A:D456 01 00000000:00000000 00:00000000 00000000     0        0 10003 1 0000000000000000 20 4 30 10 -1\n"
        );
        fs::write(&proc_tcp, active_tcp).expect("active proc/net/tcp");
        assert!(has_active_nvme_tcp_client(&proc_tcp));

        let nvmet = dir.path().join("sys/kernel/config/nvmet");
        calls.borrow_mut().clear();

        // H6 + M7: Re-export, ACL replacement, unexport, and fabric teardown MUST ALL refuse
        // without touching configfs, `brd`, or `nd-cluster0`!
        assert_eq!(run_with(&words(&["cluster-ram-export", "4", host_b]), &mut env), EXIT_FAILED);
        assert_eq!(run_with(&words(&["cluster-ram-allow-host", host_b]), &mut env), EXIT_FAILED);
        assert_eq!(run_with(&words(&["cluster-ram-unexport"]), &mut env), EXIT_FAILED);
        assert_eq!(run_with(&words(&["cluster-fabric-down"]), &mut env), EXIT_FAILED);

        assert!(
            calls.borrow().is_empty(),
            "active port 4420 peer must block ALL modprobe/ip calls: {:?}",
            calls.borrow()
        );
        assert!(nvmet.join("ports/1/subsystems/neodesk-ram-12-34").exists(), "configfs port link must remain intact");
        assert!(nvmet.join("subsystems/neodesk-ram-12-34/allowed_hosts").join(host_a).exists());
        assert!(!nvmet.join("subsystems/neodesk-ram-12-34/allowed_hosts").join(host_b).exists());
        assert_eq!(fs::read_to_string(dir.path().join("run/neodesk-cluster/ram-export-gib")).unwrap().trim(), "8");
        assert!(dir.path().join("etc/neodesk/cluster-enabled").exists());

        // Once the peer disconnects (only LISTEN remains), unexport succeeds cleanly.
        fs::write(&proc_tcp, idle_tcp).expect("disconnect peer");
        assert_eq!(run_with(&words(&["cluster-ram-unexport"]), &mut env), EXIT_OK);
        assert!(!nvmet.join("subsystems/neodesk-ram-12-34").exists());
        assert!(calls.borrow().iter().any(|c| *c == words(&[MODPROBE, "-r", "brd"])));
    }

    #[test]
    fn cluster_ram_attach_and_detach_enforce_self_guard_dm_crypt_timeouts_and_resilient_detach() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let fail_cmd = std::cell::RefCell::new(Option::<&'static str>::None);
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            if let Some(target) = *fail_cmd.borrow()
                && argv.first() == Some(&target)
            {
                return 1;
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);

        // Refuses LAN, public, loopback, and wildcard IPs on both attach & detach.
        for bad_ip in ["192.168.1.20", "10.0.0.5", "0.0.0.0", "127.0.0.1", "8.8.8.8", "10.240.0.1", "10.240.1.255"] {
            assert_eq!(run_with(&words(&["cluster-ram-attach", bad_ip]), &mut env), EXIT_REFUSED, "{bad_ip}");
            assert_eq!(run_with(&words(&["cluster-ram-detach", bad_ip]), &mut env), EXIT_REFUSED, "{bad_ip}");
        }

        // H6: Refuses self-attach when target IP matches local `nd-cluster0` IPv4.
        let bridge_dir = env.sys_net.join(CLUSTER_BRIDGE);
        fs::create_dir_all(&bridge_dir).expect("bridge");
        fs::write(bridge_dir.join(".mock_ipv4"), "10.240.12.34\n").expect("local ip");
        assert_eq!(run_with(&words(&["cluster-ram-attach", "10.240.12.34"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // Populate mock sysfs NVMe controllers (multipath naming) for peers 10.240.44.55 and 10.240.88.99.
        let ctrl = dir.path().join("sys/class/nvme/nvme2");
        fs::create_dir_all(ctrl.join("nvme2c2n1")).expect("nvme2c2n1");
        fs::write(ctrl.join("subsysnqn"), "neodesk-ram-44-55\n").expect("nqn");
        fs::write(ctrl.join("address"), "traddr=10.240.44.55,trsvcid=4420,src_addr=10.240.12.34\n").expect("addr");

        let ctrl3 = dir.path().join("sys/class/nvme/nvme3");
        fs::create_dir_all(ctrl3.join("nvme3c3n1")).expect("nvme3c3n1");
        fs::write(ctrl3.join("subsysnqn"), "neodesk-ram-88-99\n").expect("nqn3");
        fs::write(ctrl3.join("address"), "traddr=10.240.88.99,trsvcid=4420,src_addr=10.240.12.34\n").expect("addr3");

        // Pre-seed stale mapper to verify it is closed before opening fresh AES-256-XTS dm-crypt.
        fs::create_dir_all(env.dev_dir.join("mapper")).expect("mapper dir");
        fs::write(env.dev_dir.join("mapper/ndram-crypt-44-55"), "").expect("stale mapper");

        // B2 + H6: Attach passes fast cable-unplug timeouts, opens ephemeral AES-256-XTS dm-crypt,
        // and runs mkswap + swapon ONLY on `/dev/mapper/ndram-crypt-44-55` (never raw `/dev/nvme*`).
        assert_eq!(run_with(&words(&["cluster-ram-attach", "10.240.44.55"]), &mut env), EXIT_OK);
        let attach_calls = calls.borrow();
        assert!(attach_calls.iter().any(|c| *c == words(&[MODPROBE, "nvme-tcp"])));
        assert!(attach_calls.iter().any(|c| {
            *c == words(&[
                NVME,
                "connect",
                "-t",
                "tcp",
                "-n",
                "neodesk-ram-44-55",
                "-a",
                "10.240.44.55",
                "-s",
                "4420",
                "--ctrl-loss-tmo=15",
                "--fast-io-fail-tmo=5",
                "--reconnect-delay=2",
            ])
        }));
        assert!(attach_calls.iter().any(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-44-55"])));
        assert!(attach_calls.iter().any(|c| {
            *c == words(&[
                CRYPTSETUP,
                "open",
                "--type",
                "plain",
                "--cipher",
                "aes-xts-plain64",
                "--key-size",
                "512",
                "--key-file",
                "/dev/urandom",
                "/dev/nvme2n1",
                "ndram-crypt-44-55",
            ])
        }));
        assert!(
            attach_calls.iter().any(|c| *c == words(&[MKSWAP, "-L", "ndram-44-55", "/dev/mapper/ndram-crypt-44-55"]))
        );
        assert!(attach_calls.iter().any(|c| *c == words(&[SWAPON, "-p", "100", "/dev/mapper/ndram-crypt-44-55"])));
        drop(attach_calls);
        assert_eq!(
            fs::read_to_string(dir.path().join("run/neodesk-cluster/ram-attach-10.240.44.55.dev")).unwrap(),
            "/dev/nvme2n1\nndram-crypt-44-55\n"
        );

        // B2 rollback: if swapon fails while `/proc/swaps` confirms swap is inactive, cleanly closes dm-crypt mapper AND disconnects NVMe.
        fs::create_dir_all(dir.path().join("proc")).expect("proc");
        let proc_swaps = dir.path().join("proc/swaps");
        fs::write(&proc_swaps, "Filename\tType\tSize\tUsed\tPriority\n").expect("empty proc/swaps");
        calls.borrow_mut().clear();
        *fail_cmd.borrow_mut() = Some(SWAPON);
        assert_eq!(run_with(&words(&["cluster-ram-attach", "10.240.88.99"]), &mut env), EXIT_FAILED);
        assert!(calls.borrow().iter().any(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-88-99"])));
        assert!(calls.borrow().iter().any(|c| *c == words(&[NVME, "disconnect", "-n", "neodesk-ram-88-99"])));
        assert!(!dir.path().join("run/neodesk-cluster/ram-attach-10.240.88.99.dev").exists());
    }

    #[test]
    fn cluster_ram_attach_rollback_refuses_disconnect_while_swap_active_or_unreadable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let fail_cmd = std::cell::RefCell::new(SWAPON);
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            i32::from(argv.first() == Some(&*fail_cmd.borrow()))
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);

        let bridge_dir = env.sys_net.join(CLUSTER_BRIDGE);
        fs::create_dir_all(&bridge_dir).expect("bridge");
        fs::write(bridge_dir.join(".mock_ipv4"), "10.240.12.34\n").expect("local ip");
        let ctrl = dir.path().join("sys/class/nvme/nvme3");
        fs::create_dir_all(ctrl.join("nvme3c3n1")).expect("nvme3c3n1");
        fs::write(ctrl.join("subsysnqn"), "neodesk-ram-88-99\n").expect("nqn3");
        fs::write(ctrl.join("address"), "traddr=10.240.88.99,trsvcid=4420,src_addr=10.240.12.34\n").expect("addr3");

        // Safety invariant: if swapon fails while `/proc/swaps` lists the mapper as active,
        // rollback MUST NOT call `cryptsetup close` or `nvme disconnect`!
        fs::create_dir_all(dir.path().join("proc")).expect("proc");
        let proc_swaps = dir.path().join("proc/swaps");
        fs::write(
            &proc_swaps,
            "Filename\tType\tSize\tUsed\tPriority\n/dev/mapper/ndram-crypt-88-99\tpartition\t4194300\t1024\t100\n",
        )
        .expect("active proc/swaps");
        assert_eq!(run_with(&words(&["cluster-ram-attach", "10.240.88.99"]), &mut env), EXIT_FAILED);
        assert!(!calls.borrow().iter().any(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-88-99"])));
        assert!(!calls.borrow().iter().any(|c| *c == words(&[NVME, "disconnect", "-n", "neodesk-ram-88-99"])));

        // Fail CLOSED when `/proc/swaps` cannot be read during mkswap failure rollback!
        calls.borrow_mut().clear();
        *fail_cmd.borrow_mut() = MKSWAP;
        let _ = fs::remove_file(&proc_swaps);
        assert_eq!(run_with(&words(&["cluster-ram-attach", "10.240.88.99"]), &mut env), EXIT_FAILED);
        assert!(!calls.borrow().iter().any(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-88-99"])));
        assert!(!calls.borrow().iter().any(|c| *c == words(&[NVME, "disconnect", "-n", "neodesk-ram-88-99"])));
    }

    #[test]
    fn cluster_ram_detach_closes_dm_crypt_and_continues_when_swap_already_inactive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let fail_swapoff = std::cell::Cell::new(false);
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            if fail_swapoff.get() && argv.first() == Some(&SWAPOFF) {
                return 1;
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);

        let run_dir = dir.path().join("run/neodesk-cluster");
        fs::create_dir_all(&run_dir).expect("run dir");
        fs::write(run_dir.join("ram-attach-10.240.44.55.dev"), "/dev/nvme2n1\nndram-crypt-44-55\n").expect("rec 44");
        fs::write(run_dir.join("ram-attach-10.240.88.99.dev"), "/dev/nvme3n1\n").expect("legacy rec 88");

        // Detaching 10.240.44.55 runs swapoff on mapper, closes dm-crypt, and disconnects ONLY 44-55.
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.44.55"]), &mut env), EXIT_OK);
        let detach_calls = calls.borrow();
        assert!(detach_calls.iter().any(|c| *c == words(&[SWAPOFF, "/dev/mapper/ndram-crypt-44-55"])));
        assert!(detach_calls.iter().any(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-44-55"])));
        assert!(detach_calls.iter().any(|c| *c == words(&[NVME, "disconnect", "-n", "neodesk-ram-44-55"])));
        assert!(!run_dir.join("ram-attach-10.240.44.55.dev").exists());
        assert!(run_dir.join("ram-attach-10.240.88.99.dev").exists());
        drop(detach_calls);

        // M6 + Must-Fix #1 (b): When swapoff returns non-zero AND `/proc/swaps` explicitly proves the
        // remote RAM swap is already inactive (only unrelated local swap listed), detach cleanly closes
        // `dm-crypt` and disconnects NVMe.
        fs::create_dir_all(dir.path().join("proc")).expect("proc");
        fs::create_dir_all(dir.path().join("sys/block/dm-0/dm")).expect("dm-0");
        fs::write(dir.path().join("sys/block/dm-0/dm/name"), "cryptroot\n").expect("dm-0 name");
        fs::write(
            dir.path().join("proc/swaps"),
            "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n\
             /dev/zram0                              partition\t8388604\t\t0\t\t100\n\
             /dev/dm-0                               partition\t4194300\t\t0\t\t-2\n",
        )
        .expect("proc/swaps");
        calls.borrow_mut().clear();
        fail_swapoff.set(true);
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.88.99"]), &mut env), EXIT_OK);
        let resilient_calls = calls.borrow();
        assert!(resilient_calls.iter().any(|c| *c == words(&[SWAPOFF, "/dev/mapper/ndram-crypt-88-99"])));
        assert!(resilient_calls.iter().any(|c| *c == words(&[SWAPOFF, "/dev/nvme3n1"])));
        assert!(resilient_calls.iter().any(|c| *c == words(&[CRYPTSETUP, "close", "ndram-crypt-88-99"])));
        assert!(resilient_calls.iter().any(|c| *c == words(&[NVME, "disconnect", "-n", "neodesk-ram-88-99"])));
        assert!(!run_dir.join("ram-attach-10.240.88.99.dev").exists());
    }

    #[test]
    fn cluster_ram_detach_refuses_disconnect_while_swap_active_in_proc_swaps_or_unreadable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            if argv.first() == Some(&SWAPOFF) {
                return 1;
            }
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);

        let run_dir = dir.path().join("run/neodesk-cluster");
        fs::create_dir_all(&run_dir).expect("run dir");
        let rec_path = run_dir.join("ram-attach-10.240.44.55.dev");
        fs::write(&rec_path, "/dev/nvme2n1\nndram-crypt-44-55\n").expect("rec 44");
        fs::create_dir_all(dir.path().join("etc/neodesk")).expect("etc/neodesk");
        fs::write(dir.path().join("etc/neodesk/cluster-enabled"), "10.240.12.34/16\n").expect("marker");

        // Fail closed when `/proc/swaps` cannot be read (missing).
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.44.55"]), &mut env), EXIT_FAILED);
        assert!(
            !calls.borrow().iter().any(|c| matches!(c.first().map(String::as_str), Some(CRYPTSETUP | NVME))),
            "unreadable /proc/swaps must NEVER call cryptsetup close or nvme disconnect: {:?}",
            calls.borrow()
        );
        assert!(rec_path.exists());

        fs::create_dir_all(dir.path().join("proc")).expect("proc");
        let proc_swaps = dir.path().join("proc/swaps");

        // (a1) Active by `/dev/mapper/ndram-crypt-44-55` entry in `/proc/swaps`.
        calls.borrow_mut().clear();
        fs::write(
            &proc_swaps,
            "Filename\tType\tSize\tUsed\tPriority\n/dev/mapper/ndram-crypt-44-55\tpartition\t4194300\t128000\t100\n",
        )
        .expect("swaps mapper");
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.44.55"]), &mut env), EXIT_FAILED);
        assert!(!calls.borrow().iter().any(|c| matches!(c.first().map(String::as_str), Some(CRYPTSETUP | NVME))));
        assert!(rec_path.exists());

        // `cluster-fabric-down` must also refuse to delete `nd-cluster0` while local swap is still active!
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["cluster-fabric-down"]), &mut env), EXIT_FAILED);
        assert!(
            !calls.borrow().iter().any(|c| matches!(c.first().map(String::as_str), Some(CRYPTSETUP | NVME | IP))),
            "fabric down must never close dm-crypt, disconnect NVMe, or delete bridge while swap is active"
        );
        assert!(dir.path().join("etc/neodesk/cluster-enabled").exists());

        // (a2) Active by `/dev/dm-3` matched via `<dev_dir>/mapper/ndram-crypt-44-55 -> ../dm-3` symlink.
        calls.borrow_mut().clear();
        fs::create_dir_all(env.dev_dir.join("mapper")).expect("mapper dir");
        symlink("../dm-3", env.dev_dir.join("mapper/ndram-crypt-44-55")).expect("mapper symlink");
        fs::write(&proc_swaps, "Filename\tType\tSize\tUsed\tPriority\n/dev/dm-3\tpartition\t4194300\t64000\t100\n")
            .expect("swaps dm-3");
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.44.55"]), &mut env), EXIT_FAILED);
        assert!(!calls.borrow().iter().any(|c| matches!(c.first().map(String::as_str), Some(CRYPTSETUP | NVME))));
        let _ = fs::remove_file(env.dev_dir.join("mapper/ndram-crypt-44-55"));

        // (a3) Active by `/dev/dm-4` matched via `/sys/block/dm-4/dm/name == ndram-crypt-44-55`.
        calls.borrow_mut().clear();
        fs::create_dir_all(dir.path().join("sys/block/dm-4/dm")).expect("dm-4");
        fs::write(dir.path().join("sys/block/dm-4/dm/name"), "ndram-crypt-44-55\n").expect("dm-4 name");
        fs::write(&proc_swaps, "Filename\tType\tSize\tUsed\tPriority\n/dev/dm-4\tpartition\t4194300\t32000\t100\n")
            .expect("swaps dm-4");
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.44.55"]), &mut env), EXIT_FAILED);
        assert!(!calls.borrow().iter().any(|c| matches!(c.first().map(String::as_str), Some(CRYPTSETUP | NVME))));

        // (a4) Active by recorded backing `/dev/nvme2n1` device.
        calls.borrow_mut().clear();
        fs::write(&proc_swaps, "Filename\tType\tSize\tUsed\tPriority\n/dev/nvme2n1\tpartition\t4194300\t16000\t100\n")
            .expect("swaps nvme2n1");
        assert_eq!(run_with(&words(&["cluster-ram-detach", "10.240.44.55"]), &mut env), EXIT_FAILED);
        assert!(!calls.borrow().iter().any(|c| matches!(c.first().map(String::as_str), Some(CRYPTSETUP | NVME))));
        assert!(rec_path.exists());
    }

    #[test]
    fn cluster_build_pool_keeps_secrets_root_only_reuses_coordinator_tokens_and_mints_worker_creds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        let user_home = dir.path().join("home/alex");
        fs::create_dir_all(&user_home).expect("home");
        fs::write(&env.passwd_file, format!("alex:x:1000:1000:Alex:{}:/bin/bash\n", user_home.display()))
            .expect("passwd");

        // Refuses invalid roles and non-10.240.x.y IPs.
        assert_eq!(
            run_with(&words(&["cluster-build-up", "master", "10.240.1.1", "10.240.1.1"]), &mut env),
            EXIT_REFUSED
        );
        assert_eq!(
            run_with(&words(&["cluster-build-up", "coordinator", "192.168.1.1", "10.240.1.1"]), &mut env),
            EXIT_REFUSED
        );
        assert_eq!(
            run_with(&words(&["cluster-build-up", "coordinator", "10.240.1.1", "0.0.0.0"]), &mut env),
            EXIT_REFUSED
        );
        assert_eq!(run_with(&words(&["cluster-build-token", "192.168.1.9"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["cluster-build-worker-creds", "192.168.1.9"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // B1 + M4 + M5: Coordinator brings up scheduler + server, writes ONLY root-owned 0600 files
        // inside 0700 `/run/neodesk-sccache/`, returns `client_token` for stdout, and NEVER writes or
        // chowns anything inside `$HOME` or `/run/user/<uid>`!
        let returned_tok = cluster_build_up("coordinator", "10.240.10.1", "10.240.10.1", &mut env)
            .expect("coordinator up")
            .expect("client token returned");
        assert_eq!(returned_tok, "mock_shared_client_token_0123456789abcdef");

        let sccache_dir = dir.path().join("run/neodesk-sccache");
        assert_eq!(fs::metadata(&sccache_dir).unwrap().permissions().mode() & 0o777, 0o700);
        let sched_conf = sccache_dir.join("scheduler.conf");
        let srv_conf = sccache_dir.join("server.conf");
        let client_tok_file = sccache_dir.join("client.token");
        for path in [&sched_conf, &srv_conf, &client_tok_file] {
            assert!(path.is_file(), "expected {}", path.display());
            let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "secret config {} must be 0600", path.display());
        }
        assert!(fs::read_to_string(&sched_conf).unwrap().contains("public_addr = \"10.240.10.1:10600\""));
        assert!(fs::read_to_string(&srv_conf).unwrap().contains("public_addr = \"10.240.10.1:10501\""));
        assert_eq!(fs::read_to_string(&client_tok_file).unwrap().trim(), returned_tok);
        assert!(!user_home.join(".config/sccache/config").exists(), "root must NEVER write into user $HOME");
        assert!(
            !env.runtime_root.join("1000/neodesk-cluster/scheduler-auth.conf").exists(),
            "root must NEVER write into /run/user/<uid>"
        );
        assert!(
            !calls.borrow().iter().any(|c| c.first().is_some_and(|b| b.contains("chown"))),
            "cluster_ops must NEVER invoke chown"
        );
        assert!(calls.borrow().iter().any(|c| c.contains(&"--unit=neodesk-sccache-scheduler".to_owned())
            && c.contains(&"--property=Environment=SCCACHE_NO_DAEMON=1".to_owned())));
        assert!(calls.borrow().iter().any(|c| c.contains(&"--unit=neodesk-sccache-server".to_owned())
            && c.contains(&"--property=Environment=SCCACHE_NO_DAEMON=1".to_owned())));

        // M2: Restarting coordinator on the same IP reuses existing JWT secret & client token
        // without regenerating keys (preserving connected workers).
        calls.borrow_mut().clear();
        let sched_before = fs::read_to_string(&sched_conf).unwrap();
        let reused_tok = cluster_build_up("coordinator", "10.240.10.1", "10.240.10.1", &mut env)
            .expect("coordinator restart")
            .expect("reused client token");
        assert_eq!(reused_tok, returned_tok);
        assert_eq!(fs::read_to_string(&sched_conf).unwrap(), sched_before);
        assert!(
            !calls.borrow().iter().any(|c| c.contains(&"generate-jwt-hs256-key".to_owned())),
            "coordinator restart must reuse existing JWT secret"
        );
        assert!(
            !calls.borrow().iter().any(|c| c.contains(&"generate-shared-token".to_owned())),
            "coordinator restart must reuse existing client token"
        );

        // Both backwards-compatible `cluster-build-token` and new `cluster-build-worker-creds` work.
        assert_eq!(run_with(&words(&["cluster-build-token", "10.240.10.2"]), &mut env), EXIT_OK);
        let (worker_jwt, worker_client_tok) =
            cluster_build_worker_creds("10.240.10.2", &mut env).expect("worker creds");
        assert_eq!(worker_jwt, "mock.jwt.minted_worker_token");
        assert_eq!(worker_client_tok, returned_tok);
        assert_eq!(run_with(&words(&["cluster-build-worker-creds", "10.240.10.2"]), &mut env), EXIT_OK);

        // Worker mode starts server unit from stdin credentials without touching `$HOME`.
        calls.borrow_mut().clear();
        env.pin_stdin = Some("server_jwt_token=signed.worker.jwt\nclient_token=shared_cli_tok\n".to_owned());
        assert_eq!(run_with(&words(&["cluster-build-up", "worker", "10.240.10.1", "10.240.10.2"]), &mut env), EXIT_OK);
        assert!(fs::read_to_string(&srv_conf).unwrap().contains("token = \"signed.worker.jwt\""));
        assert!(fs::read_to_string(&srv_conf).unwrap().contains("public_addr = \"10.240.10.2:10501\""));
        assert!(!user_home.join(".config/sccache/config").exists());
        assert!(calls.borrow().iter().any(|c| c.contains(&"--unit=neodesk-sccache-server".to_owned())));

        // Teardown stops both units and deletes all root-only secrets so next start rotates fresh keys.
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["cluster-build-down"]), &mut env), EXIT_OK);
        assert!(!sched_conf.exists());
        assert!(!srv_conf.exists());
        assert!(!client_tok_file.exists());
        assert!(!dir.path().join("run/neodesk-cluster/build-pool.json").exists());
        assert!(calls.borrow().iter().any(|c| *c == words(&[SYSTEMCTL, "stop", "neodesk-sccache-scheduler.service"])));
        assert!(calls.borrow().iter().any(|c| *c == words(&[SYSTEMCTL, "stop", "neodesk-sccache-server.service"])));
    }
}
