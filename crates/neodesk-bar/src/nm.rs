//! NetworkManager for the bar: the shared cache ([`neodesk_services::nm`], which Settings uses too) and the bar's
//! reading of it.

pub use neodesk_services::nm::*;

use crate::dbus;
use crate::text::{Link, NetworkState};

/// How the computer is online, from the primary connection (the bar's network item).
#[must_use]
pub fn network_state(nm: &Nm) -> NetworkState {
    let primary = dbus::string(&nm.manager(), "PrimaryConnection");
    let device = nm.active(&primary).and_then(|a| a.devices.first().and_then(|d| nm.device(d)));
    let vpn = paths_of(nm.manager().get("ActiveConnections")).iter().any(|path| {
        let props = nm.props(path, ACTIVE).unwrap_or_default();
        dbus::boolean(&props, "Vpn") || dbus::string(&props, "Type") == "wireguard"
    });
    match device {
        Some(device) if device.device_type == DEVICE_TYPE_WIFI => {
            let point = device.active_access_point.and_then(|p| nm.access_point(&p));
            let (essid, signal) = point.map(|p| (p.name(), p.strength)).unwrap_or_default();
            NetworkState { link: Link::Wifi, essid, signal, vpn }
        }
        Some(device) if device.device_type == DEVICE_TYPE_ETHERNET => {
            NetworkState { link: Link::Ethernet, essid: String::new(), signal: 0, vpn }
        }
        _ => NetworkState::offline(),
    }
}
