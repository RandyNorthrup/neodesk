// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NetworkManager for the bar: the shared cache ([`neodesk_services::nm`], which Settings uses too) and the bar's
//! reading of it.

use std::collections::HashSet;
use std::path::Path;

pub use neodesk_services::nm::*;

use crate::dbus;
use crate::flyouts::network::internal_links;
use crate::text::{Link, NetworkState};

fn is_external_device<S: std::hash::BuildHasher>(device: &Device, internal_ifaces: &HashSet<String, S>) -> bool {
    matches!(device.device_type, DEVICE_TYPE_WIFI | DEVICE_TYPE_ETHERNET)
        && !internal_ifaces.contains(&device.interface)
}

/// Pick the active network device to display on the bar, ignoring machine-internal USB bridges (e.g. Apple T2 Bridge)
/// that stay permanently connected even when Wi-Fi is offline or reconnecting.
#[must_use]
pub fn select_display_device<S: std::hash::BuildHasher>(
    primary: Option<&Device>,
    active_devices: &[Device],
    internal_ifaces: &HashSet<String, S>,
) -> Option<Device> {
    let primary = primary?;
    if is_external_device(primary, internal_ifaces) {
        return Some(primary.clone());
    }
    if !internal_ifaces.contains(&primary.interface) {
        return None;
    }
    // PrimaryConnection is a machine-internal bridge (e.g. Apple T2 Bridge): fall back to any active external link.
    active_devices
        .iter()
        .find(|d| d.device_type == DEVICE_TYPE_WIFI && is_external_device(d, internal_ifaces))
        .or_else(|| {
            active_devices
                .iter()
                .find(|d| d.device_type == DEVICE_TYPE_ETHERNET && is_external_device(d, internal_ifaces))
        })
        .cloned()
}

/// How the computer is online, from the primary non-internal connection (the bar's network item).
#[must_use]
pub fn network_state(nm: &Nm) -> NetworkState {
    let (internal_ifaces, _) = internal_links(Path::new(SYS_NET));
    let primary = dbus::string(&nm.manager(), "PrimaryConnection");
    let primary_device = nm.active(&primary).and_then(|a| a.devices.first().and_then(|d| nm.device(d)));
    let active_devices: Vec<Device> =
        nm.active_connections().into_iter().flat_map(|a| a.devices).filter_map(|d| nm.device(&d)).collect();
    let device = select_display_device(primary_device.as_ref(), &active_devices, &internal_ifaces);
    let vpn = paths_of(nm.manager().get("ActiveConnections")).iter().any(|path| {
        let props = nm.props(path, ACTIVE).unwrap_or_default();
        dbus::boolean(&props, "Vpn") || dbus::string(&props, "Type") == "wireguard"
    });
    match device {
        Some(device) if device.device_type == DEVICE_TYPE_WIFI => {
            let point = device.active_access_point.and_then(|p| nm.access_point(&p));
            let (essid, signal) = point.map_or_default(|p| (p.name(), p.strength));
            NetworkState { link: Link::Wifi, essid, signal, vpn }
        }
        Some(device) if device.device_type == DEVICE_TYPE_ETHERNET => {
            NetworkState { link: Link::Ethernet, essid: String::new(), signal: 0, vpn }
        }
        _ => NetworkState::offline(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(iface: &str, device_type: i64) -> Device {
        Device { interface: iface.to_owned(), device_type, ..Device::default() }
    }

    #[test]
    fn internal_t2_bridge_is_ignored_in_favour_of_wifi_or_offline() {
        let internal = HashSet::from(["enp1s0f1u1".to_owned()]);
        let bridge = dev("enp1s0f1u1", DEVICE_TYPE_ETHERNET);
        let wifi = dev("wlan0", DEVICE_TYPE_WIFI);

        // When T2 Bridge is PrimaryConnection while Wi-Fi is also active, show Wi-Fi.
        let picked = select_display_device(Some(&bridge), &[bridge.clone(), wifi.clone()], &internal);
        assert_eq!(picked.map(|d| d.interface), Some("wlan0".to_owned()));

        // When only T2 Bridge is active, report offline (None) rather than fake Ethernet.
        let offline = select_display_device(Some(&bridge), std::slice::from_ref(&bridge), &internal);
        assert!(offline.is_none());

        // Real external Ethernet still wins when it is primary.
        let eth = dev("enp0s20u1", DEVICE_TYPE_ETHERNET);
        let picked_eth = select_display_device(Some(&eth), &[eth.clone(), wifi], &internal);
        assert_eq!(picked_eth.map(|d| d.interface), Some("enp0s20u1".to_owned()));
    }
}
