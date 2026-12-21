// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged Thunderbolt Daisy-Chain Unified Cluster Fabric (`nd-cluster0`) helper (`H188`).
//!
//! Creates a Layer-2 STP bridge (`nd-cluster0`, MTU `65520`) enslaving all local `thunderbolt*`
//! point-to-point links so 2, 3, 4+ devices chained in series via Thunderbolt/USB4 automatically
//! form one unified 20–40 Gbps broadcast fabric with loop protection and zero manual routing.

use std::fs;
use std::path::Path;

use neodesk_core::cluster::{
    CLUSTER_BRIDGE, CLUSTER_MTU, DEFAULT_CONTROL_PORT, DEFAULT_LLM_RPC_PORT, is_valid_cluster_cidr,
};

use crate::{Environment, HelperError, IP};

const MODPROBE: &str = "/usr/bin/modprobe";
const SYSCTL: &str = "/usr/bin/sysctl";
const FIREWALL_CMD: &str = "/usr/bin/firewall-cmd";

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
    if env.use_mock_stdin_exec {
        return true;
    }
    Path::new(FIREWALL_CMD).is_file()
        && std::process::Command::new("/usr/bin/systemctl")
            .args(["is-active", "--quiet", "firewalld"])
            .status()
            .is_ok_and(|s| s.success())
}

/// Bring up the Thunderbolt daisy-chain L2 STP bridge (`nd-cluster0`, MTU `65520`) at `cidr`.
pub(crate) fn cluster_fabric_up(cidr: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !is_valid_cluster_cidr(cidr) {
        return Err(HelperError::Refused(format!(
            "invalid cluster fabric CIDR {cidr:?} (must be 10.240.<1..254>.<1..254>/16)"
        )));
    }
    let mtu = CLUSTER_MTU.to_string();
    let _ = (env.run)(&[MODPROBE, "thunderbolt_net"]);
    let _ = (env.run)(&[SYSCTL, "-w", "net.ipv4.ip_forward=1"]);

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
        if rc != 0 {
            return Err(HelperError::Failed(format!("failed to create bridge {CLUSTER_BRIDGE}")));
        }
    }
    let _ = (env.run)(&[IP, "link", "set", "dev", CLUSTER_BRIDGE, "mtu", &mtu, "up"]);
    let rc_addr = (env.run)(&[IP, "addr", "replace", cidr, "dev", CLUSTER_BRIDGE]);
    if rc_addr != 0 {
        return Err(HelperError::Failed(format!("failed to assign {cidr} to {CLUSTER_BRIDGE}")));
    }

    for iface in thunderbolt_ifaces_in(&env.sys_net) {
        let _ = (env.run)(&[IP, "link", "set", "dev", &iface, "mtu", &mtu, "master", CLUSTER_BRIDGE, "up"]);
    }

    // Open temporary runtime firewalld ports (non-permanent: cleared automatically on stop or reboot).
    if firewalld_active(env) {
        let ctrl_port = format!("{DEFAULT_CONTROL_PORT}/tcp");
        let llm_port = format!("{DEFAULT_LLM_RPC_PORT}/tcp");
        let _ = (env.run)(&[FIREWALL_CMD, "--add-port", &ctrl_port]);
        let _ = (env.run)(&[FIREWALL_CMD, "--add-port", &llm_port]);
        let _ = (env.run)(&[FIREWALL_CMD, "--add-port", "47984-48010/tcp"]);
        let _ = (env.run)(&[FIREWALL_CMD, "--add-port", "47998-48010/udp"]);
    }
    Ok(())
}

/// Tear down the Thunderbolt daisy-chain bridge (`nd-cluster0`) and remove temporary firewall ports.
pub(crate) fn cluster_fabric_down(env: &mut Environment<'_>) {
    for iface in thunderbolt_ifaces_in(&env.sys_net) {
        let _ = (env.run)(&[IP, "link", "set", "dev", &iface, "nomaster"]);
    }
    let _ = (env.run)(&[IP, "link", "delete", CLUSTER_BRIDGE, "type", "bridge"]);
    if firewalld_active(env) {
        let ctrl_port = format!("{DEFAULT_CONTROL_PORT}/tcp");
        let llm_port = format!("{DEFAULT_LLM_RPC_PORT}/tcp");
        let _ = (env.run)(&[FIREWALL_CMD, "--remove-port", &ctrl_port]);
        let _ = (env.run)(&[FIREWALL_CMD, "--remove-port", &llm_port]);
        let _ = (env.run)(&[FIREWALL_CMD, "--remove-port", "47984-48010/tcp"]);
        let _ = (env.run)(&[FIREWALL_CMD, "--remove-port", "47998-48010/udp"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EXIT_OK, EXIT_REFUSED, run_with};

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn cluster_fabric_validates_cidr_creates_stp_bridge_with_jumbo_mtu_and_enslaves_chain_ports() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        fs::create_dir_all(env.sys_net.join("thunderbolt0/device")).expect("tb0");
        fs::create_dir_all(env.sys_net.join("thunderbolt1/device")).expect("tb1");

        // Refuses non-10.240/16 CIDRs cleanly.
        assert_eq!(run_with(&words(&["cluster-fabric-up", "192.168.1.5/24"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // Brings up STP bridge + jumbo MTU + enslaves both daisy-chain ports.
        assert_eq!(run_with(&words(&["cluster-fabric-up", "10.240.12.34/16"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert!(invoked.iter().any(|c| c.contains(&"bridge".to_owned()) && c.contains(&"stp_state".to_owned())));
        assert!(invoked.iter().any(|c| c.contains(&"thunderbolt0".to_owned()) && c.contains(&"65520".to_owned())));
        assert!(invoked.iter().any(|c| c.contains(&"thunderbolt1".to_owned()) && c.contains(&"65520".to_owned())));
        drop(invoked);

        // Clean teardown detaches chain ports and removes bridge.
        calls.borrow_mut().clear();
        assert_eq!(run_with(&words(&["cluster-fabric-down"]), &mut env), EXIT_OK);
        assert!(
            calls.borrow().iter().any(|c| c.contains(&"delete".to_owned()) && c.contains(&CLUSTER_BRIDGE.to_owned()))
        );
    }
}
