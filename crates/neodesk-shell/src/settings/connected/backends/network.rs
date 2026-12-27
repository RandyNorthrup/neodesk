// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NetworkManager for Settings: Wi-Fi, wired, VPN and the per-connection settings the Network page shows
//! (`neodesk.settings.backends.network`).
//!
//! Reads come from NetworkManager's objects as [`Nm`] caches them (libnm's `NMClient` cache in the Python page).
//! Changes are asynchronous in NetworkManager; their outcome is reported through `on_done` with a sentence for the
//! user. Validation happens before anything is sent, so a bad address never reaches NetworkManager.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

use gio::prelude::*;
use indexmap::IndexMap;
use neodesk_core::hotspot::{HotspotProfile, HotspotProfileStore};
use neodesk_services::dbus::{self, CallError};
use neodesk_services::nm::{self, Nm};
use wait_timeout::ChildExt;
use zbus::{OwnedVariant, Str, Variant};

use super::ipaddr::{self, IPV4, IPV6, Interface, Ip};
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools;

/// The connection types listed as VPNs.
pub const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];
/// The files `nmcli` imports, by suffix.
pub const IMPORT_TYPES: [(&str, &str); 3] = [(".ovpn", "openvpn"), (".conf", "wireguard"), (".pcf", "vpnc")];

/// Manual VPN setup choices shown in Settings → Network → VPN (`(key, label)`).
pub const VPN_SETUP_KINDS: [(&str, &str); 11] = [
    ("", "Choose a VPN type to set up manually"),
    ("wireguard", "WireGuard (modern, fast)"),
    ("openvpn", "OpenVPN"),
    ("ikev2", "IKEv2 / IPsec (strongSwan)"),
    ("l2tp", "L2TP / IPsec"),
    ("openconnect-anyconnect", "Cisco AnyConnect (OpenConnect)"),
    ("openconnect-gp", "Palo Alto GlobalProtect"),
    ("openconnect-pulse", "Pulse Secure / Ivanti / Juniper"),
    ("openconnect-fortinet", "Fortinet FortiGate SSL VPN"),
    ("vpnc", "Cisco IPsec (VPNC)"),
    ("pptp", "PPTP (legacy)"),
];

/// Transport & port presets for manual `OpenVPN` connections.
pub const OPENVPN_PROTO_PORTS: [(&str, &str); 4] = [
    ("udp-1194", "UDP 1194 (Standard)"),
    ("tcp-443", "TCP 443 (Firewall-friendly)"),
    ("udp-443", "UDP 443"),
    ("tcp-1194", "TCP 1194"),
];

/// Privacy & access-level presets for Internet Connection Sharing (`(key, label)`).
pub const SHARE_ACCESS_LEVELS: [(&str, &str); 3] = [
    ("isolated", "Internet only (Isolated — blocks SSH, files & local services)"),
    ("lan", "Internet + Local Devices (Home — allows printers, files & SSH)"),
    ("trusted", "Full Access (Trusted — unrestricted local network access)"),
];

/// Wi-Fi hotspot security modes (`(key, label)`).
pub const SHARE_WIFI_SECURITY: [(&str, &str); 3] = [
    ("wpa2", "WPA2 Personal (Most compatible — Recommended)"),
    ("wpa3", "WPA3 Personal (Strongest encryption)"),
    ("open", "Open (Public — no password)"),
];

/// Wi-Fi hotspot radio bands (`(key, label)`).
pub const SHARE_WIFI_BANDS: [(&str, &str); 3] =
    [("auto", "Automatic"), ("a", "5 GHz (Faster)"), ("bg", "2.4 GHz (Wider range)")];

/// Bridge interface name created for Bluetooth PAN (NAP) Internet sharing.
pub const BLUETOOTH_SHARE_BRIDGE: &str = "neodesk-bt0";
/// Hardened `firewalld` zone allowing DHCP/DNS + outbound Internet NAT while blocking host ports.
pub const ZONE_SHARED_ISOLATED: &str = "neodesk-shared-isolated";
/// Trusted `firewalld` zone allowing DHCP/DNS + LAN file sharing, printing & SSH alongside Internet NAT.
pub const ZONE_SHARED_LAN: &str = "neodesk-shared-lan";
/// How long an import may take.
pub const IMPORT_TIMEOUT: Duration = Duration::from_secs(30);
/// The Wi-Fi hardware address policies Settings offers.
pub const MAC_POLICIES: [&str; 3] = ["permanent", "stable", "random"];
/// How a connection gets its address.
pub const IP_METHODS: [&str; 3] = ["auto", "manual", "disabled"];
/// `NMMetered` by the page's keys.
pub const METERED: [(&str, i64); 3] = [("unknown", 0), ("yes", 1), ("no", 2)];
/// Network firewall zone keys (mapped natively by NetworkManager onto `firewalld`).
pub const ZONES: [&str; 3] = ["", "public", "home"];
/// The page that a captive portal redirects to its sign-in page.
pub const PORTAL_PAGE: &str = "http://neverssl.com/";
/// The longest SSID.
pub const MAX_SSID_BYTES: usize = 32;
/// A WPA passphrase's length.
pub const MIN_PSK: usize = 8;
/// A WPA passphrase's longest length.
pub const MAX_PSK: usize = 63;
/// `NM_SETTINGS_UPDATE2_FLAG_TO_DISK`.
pub const UPDATE2_TO_DISK: u32 = 0x1;
/// `NM_SETTING_PROXY_METHOD_NONE` and `_AUTO`.
pub const PROXY_NONE: i32 = 0;
const PROXY_AUTO: i32 = 1;
/// `NM_DEVICE_TYPE_VETH`: libnm's `NMDeviceVeth` is an `NMDeviceEthernet`.
pub const DEVICE_TYPE_VETH: i64 = 20;
const DEVICE_STATE_UNAVAILABLE: u32 = 20;
const WIRELESS: &str = "802-11-wireless";
const SECURITY: &str = "802-11-wireless-security";
const NM_PROPERTIES_TARGET: (&str, &str) = (nm::NM, nm::NM_PATH);
/// How a change NetworkManager would refuse is reported.
pub const REFUSED: &str = "NetworkManager would not accept that: ";
/// What libnm waits for a D-Bus reply by default.
const DEFAULT_TIMEOUT_MS: i32 = -1;

/// A network in range (the strongest access point of an SSID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    /// Its name.
    pub ssid: String,
    /// Signal strength, percent.
    pub strength: i64,
    /// It needs a password.
    pub secured: bool,
    /// It is the one in use.
    pub active: bool,
    /// A connection is saved for it.
    pub saved: bool,
}

/// Fixed addressing: `address` with its prefix (192.168.1.20/24), a gateway, DNS servers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ManualIp {
    /// Address/prefix.
    pub address: String,
    /// Gateway ("" for none).
    pub gateway: String,
    /// DNS servers, space separated.
    pub dns: String,
}

/// How a connection gets its address: `method` and, for "manual", the fixed addressing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpConfig {
    /// auto, manual, disabled …
    pub method: String,
    /// The fixed addressing.
    pub manual: Option<ManualIp>,
}

impl IpConfig {
    /// Addressing by `method` alone.
    #[must_use]
    pub fn new(method: &str) -> Self {
        Self { method: method.to_owned(), manual: None }
    }
}

/// Live summary of the primary active connection for Settings' Basic page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveNetworkSummary {
    /// Connection display name / SSID.
    pub name: String,
    /// Saved profile UUID.
    pub uuid: String,
    /// Kernel interface name (e.g. `wlan0`).
    pub interface: String,
    /// Firewall zone (`"home"` = Private, `"public"` or `""` = Public).
    pub zone: String,
    /// Single-line summary (name, interface, band/speed/security).
    pub summary_line: String,
    /// Single-line IPv4/Gateway/DNS summary.
    pub addressing_line: String,
    /// Whether this connection is Wi-Fi (supports password reveal/copy).
    pub is_wifi: bool,
}

/// The per-connection settings Settings shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    /// Join automatically.
    pub autoconnect: bool,
    /// A [`METERED`] key.
    pub metered: String,
    /// Firewall zone (`""`, `"public"`, or `"home"`).
    pub zone: String,
    /// A [`MAC_POLICIES`] entry, or "" for NetworkManager's default.
    pub mac_policy: String,
    /// The PAC URL, "" for none.
    pub proxy: String,
    /// IPv4 addressing.
    pub ip4: IpConfig,
    /// IPv6 addressing.
    pub ip6: IpConfig,
}

/// A saved connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Its UUID.
    pub uuid: String,
    /// Its name.
    pub name: String,
    /// 802-11-wireless, 802-3-ethernet, vpn, wireguard …
    pub kind: String,
    /// Human-readable VPN protocol label (`"WireGuard"`, `"OpenVPN"`, `"IKEv2 / IPsec"`, …), empty for non-VPNs.
    pub vpn_kind: String,
    /// It is in use.
    pub active: bool,
}

/// Parameters collected by Settings → Network → VPN to create any native NetworkManager VPN profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VpnSetupSpec {
    /// One of [`VPN_SETUP_KINDS`] (excluding `""`).
    pub kind: String,
    /// Display name for the new VPN profile.
    pub name: String,
    /// Remote gateway hostname or `host:port`.
    pub gateway: String,
    /// Account username (where applicable).
    pub username: String,
    /// Account password (where applicable; empty prompts on connect).
    pub password: String,
    /// Pre-shared key (`IPsec` PSK, VPNC group secret, or optional `WireGuard` preshared key).
    pub psk: String,
    /// Protocol-specific extra field (`OpenVPN` transport preset, VPNC group ID, or PPTP domain).
    pub group: String,
    /// Optional CA certificate file path (`~` supported).
    pub ca_cert: String,
    /// Optional client certificate file path (`OpenVPN`, `~` supported).
    pub client_cert: String,
    /// Optional client private key file path (`OpenVPN`, `~` supported).
    pub client_key: String,
    /// `WireGuard` interface IPv4/IPv6 CIDR and optional comma-separated DNS (e.g. `10.0.0.2/24, 1.1.1.1`).
    pub wg_address: String,
    /// `WireGuard` interface private key (base64).
    pub wg_private_key: String,
    /// `WireGuard` remote peer public key (base64).
    pub wg_server_pubkey: String,
    /// `WireGuard` allowed IPs (defaults to `0.0.0.0/0, ::/0` when blank).
    pub wg_allowed_ips: String,
    /// Route only VPN subnets over the tunnel (`ipv4.never-default yes` + `ipv6.never-default yes`).
    pub split_tunnel: bool,
    /// Connect automatically whenever networking comes online.
    pub autoconnect: bool,
}

/// A Wi-Fi adapter and its monitor-mode capability/state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiAdapterInfo {
    /// Kernel interface name (e.g. `wlan0`).
    pub interface: String,
    /// Whether the wireless phy supports 802.11 monitor mode.
    pub supports_monitor: bool,
    /// Whether the interface is currently in monitor mode (`ARPHRD_IEEE80211_RADIOTAP`).
    pub monitor_active: bool,
}

/// Physical transport bus of an adapter that can share this computer's Internet connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareBus {
    /// Wi-Fi AP hotspot (internal or USB Wi-Fi card).
    Wifi,
    /// Thunderbolt 3/4/USB4 peer-to-peer networking (`thunderbolt_net`).
    Thunderbolt,
    /// USB / USB-C Ethernet adapter or direct USB network link (`cdc_ncm`/`cdc_ether`/`rndis_host`/`r8152`).
    Usb,
    /// Wired `PCIe` / onboard Ethernet NIC.
    Ethernet,
    /// Bluetooth PAN (Network Access Point) tethering (`org.bluez.NetworkServer1`).
    Bluetooth,
}

impl ShareBus {
    /// Key prefix encoded into [`ShareAdapter::key`].
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Thunderbolt => "thunderbolt",
            Self::Usb => "usb",
            Self::Ethernet => "ethernet",
            Self::Bluetooth => "bluetooth",
        }
    }

    /// Human-readable short bus label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi Hotspot",
            Self::Thunderbolt => "Thunderbolt PC-to-PC",
            Self::Usb => "USB / USB-C Connection",
            Self::Ethernet => "Ethernet NIC",
            Self::Bluetooth => "Bluetooth Tethering (PAN)",
        }
    }
}

/// One hardware adapter available as an Internet Connection Sharing target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareAdapter {
    /// Encoded target key (`"<bus>:<iface>"`, e.g. `"wifi:wlan0"`, `"thunderbolt:thunderbolt0"`, `"bluetooth:hci0"`).
    pub key: String,
    /// Kernel interface or Bluetooth adapter name (`wlan0`, `thunderbolt0`, `enp66s0u2u4`, `hci0`).
    pub interface: String,
    /// Physical bus type.
    pub bus: ShareBus,
    /// User-facing menu label.
    pub label: String,
}

/// One currently active Internet Connection Sharing session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveShare {
    /// NetworkManager connection UUID (for teardown).
    pub uuid: String,
    /// Connection display name / SSID.
    pub name: String,
    /// Kernel interface name (`wlan0`, `thunderbolt0`, `neodesk-bt0`, …).
    pub interface: String,
    /// Human-readable summary (transport + privacy/access level).
    pub summary: String,
    /// Bluetooth adapter name (`Some("hci0")`) when this share also registered BlueZ NAP.
    pub bluetooth_adapter: Option<String>,
}

/// Parameters collected by Settings → Network → Internet sharing to start sharing over any adapter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShareSpec {
    /// Target key (`"<bus>:<iface>"` from [`ShareAdapter::key`]).
    pub target: String,
    /// Custom SSID (Wi-Fi) or connection display name (empty uses automatic `NeoDesk-<host>` / adapter default).
    pub name: String,
    /// Wi-Fi security mode (`"wpa2"`, `"wpa3"`, `"open"`).
    pub security: String,
    /// Wi-Fi passphrase (empty auto-generates a strong passphrase for WPA2/WPA3).
    pub passphrase: String,
    /// Wi-Fi radio band (`"auto"`, `"a"`, `"bg"`).
    pub band: String,
    /// Hide Wi-Fi SSID (stealth network).
    pub hidden_ssid: bool,
    /// Enable Wi-Fi AP client isolation (`802-11-wireless.ap-isolation=1`).
    pub ap_isolation: bool,
    /// Privacy & firewall access level (`"isolated"`, `"lan"`, `"trusted"`).
    pub access_level: String,
    /// Optional custom IPv4 host subnet CIDR (e.g. `"10.42.5.1/24"`), empty for NetworkManager default.
    pub subnet: String,
}

/// What the Network page asks of NetworkManager (tests pass a fake).
pub trait NetworkService {
    /// Whether Wi-Fi is switched on.
    fn wifi_enabled(&self) -> bool;
    /// Switch Wi-Fi on or off.
    ///
    /// # Errors
    /// NetworkManager refused.
    fn set_wifi_enabled(&self, enabled: bool) -> Res<()>;
    /// Networks in range, strongest first, the connected one at the top.
    fn networks(&self) -> Vec<WifiNetwork>;
    /// (interface, state) of each wired adapter.
    fn wired(&self) -> Vec<(String, String)>;
    /// VPN and `WireGuard` connections.
    fn vpns(&self) -> Vec<Profile>;
    /// Whether NetworkManager detected a login page.
    fn portal(&self) -> bool;
    /// Saved connections, by name.
    fn profiles(&self) -> Vec<Profile>;
    /// A saved connection's settings.
    ///
    /// # Errors
    /// The connection no longer exists.
    fn details(&self, uuid: &str) -> Res<Details>;
    /// IP method and, for manual, the fixed addressing.
    ///
    /// # Errors
    /// The values are not valid, or the connection no longer exists.
    fn set_ip(&self, uuid: &str, family: u8, method: &str, manual: Option<ManualIp>) -> Res<()>;
    /// Join automatically when in range.
    ///
    /// # Errors
    /// The connection no longer exists.
    fn set_autoconnect(&self, uuid: &str, enabled: bool) -> Res<()>;
    /// Treat the connection as metered.
    ///
    /// # Errors
    /// Not a [`METERED`] key, or the connection no longer exists.
    fn set_metered(&self, uuid: &str, value: &str) -> Res<()>;
    /// The Wi-Fi hardware address policy.
    ///
    /// # Errors
    /// Not a policy, not a Wi-Fi connection, or it no longer exists.
    fn set_mac_policy(&self, uuid: &str, policy: &str) -> Res<()>;
    /// A proxy auto-configuration URL ("" for no proxy).
    ///
    /// # Errors
    /// Not a web address, or the connection no longer exists.
    fn set_proxy(&self, uuid: &str, pac_url: &str) -> Res<()>;
    /// Import a VPN file.
    ///
    /// # Errors
    /// Not a VPN file, or nmcli refused it.
    fn import_vpn(&self, path: &str) -> Res<String>;
    /// Create a new VPN connection of any supported protocol natively in NetworkManager.
    ///
    /// # Errors
    /// Validation failed, required plugin missing, or `nmcli` refused.
    fn create_vpn(&self, _spec: &VpnSetupSpec) -> Res<String> {
        Err(SettingError::new("VPN creation is not available"))
    }
    /// Permanently delete a saved connection by `uuid`.
    ///
    /// # Errors
    /// The connection does not exist or NetworkManager refused.
    fn delete_connection(&self, _uuid: &str) -> Res<String> {
        Err(SettingError::new("removing connections is not available"))
    }
    /// Generate a fresh `WireGuard` `(private_key, public_key)` pair via `wg`.
    ///
    /// # Errors
    /// `wg` (`wireguard-tools`) is missing or failed.
    fn generate_wireguard_keypair(&self) -> Res<(String, String)> {
        Err(SettingError::new("WireGuard key generation is not available"))
    }
    /// Join `ssid` (its saved settings, or `password` for a new network).
    ///
    /// # Errors
    /// Not a valid name or password, or there is no Wi-Fi adapter.
    fn connect_wifi(&self, ssid: &str, password: &str, hidden: bool) -> Res<String>;
    /// Join an Enterprise WPA2/WPA3 802.1X Wi-Fi network (`wpa-eap` + `802-1x`).
    ///
    /// # Errors
    /// Invalid SSID/credentials, or no Wi-Fi adapter.
    fn connect_enterprise_wifi(
        &self,
        _ssid: &str,
        _identity: &str,
        _password: &str,
        _eap: &str,
        _phase2_auth: &str,
        _hidden: bool,
    ) -> Res<String> {
        Err(SettingError::new("enterprise Wi-Fi is not available"))
    }
    /// Delete every saved connection for `ssid`.
    ///
    /// # Errors
    /// It is not saved.
    fn forget(&self, ssid: &str) -> Res<String>;
    /// Connect a saved connection, or disconnect it if it is active.
    ///
    /// # Errors
    /// The connection no longer exists.
    fn toggle(&self, uuid: &str) -> Res<String>;
    /// Detected Wi-Fi adapters and their monitor-mode capability/state.
    fn wifi_adapters(&self) -> Vec<WifiAdapterInfo> {
        Vec::new()
    }
    /// Enable or disable wireless monitor mode on `iface` through `neodesk-helper`.
    ///
    /// # Errors
    /// The helper refused or failed.
    fn set_monitor_mode(&self, _iface: &str, _enable: bool) -> Res<String> {
        Err(SettingError::new("monitor mode is not available"))
    }
    /// Fetch the saved Wi-Fi passphrase for connection `uuid` via NetworkManager `GetSecrets`.
    ///
    /// # Errors
    /// The connection does not exist or NetworkManager refused.
    fn connection_password(&self, _uuid: &str) -> Res<Option<String>> {
        Ok(None)
    }
    /// Set the connection's `firewalld` zone (`""`, `"public"`, or `"home"`).
    ///
    /// # Errors
    /// Not a valid zone or the connection no longer exists.
    fn set_zone(&self, _uuid: &str, _zone: &str) -> Res<()> {
        Ok(())
    }
    /// Live runtime summary for the currently active primary network connection (Wi-Fi preferred, else Wired).
    fn active_summary(&self) -> Option<ActiveNetworkSummary> {
        None
    }
    /// Start an asynchronous Internet speed test, calling `on_update` with live progress/final text.
    ///
    /// # Errors
    /// Speed testing is unavailable.
    fn start_speed_test(&self, _on_update: Rc<dyn Fn(String)>) -> Res<String> {
        Err(SettingError::new("speed test is not available"))
    }
    /// Current Wi-Fi Hotspot summary (`Some(ssid)` when broadcasting, `None` when off).
    fn active_hotspot_name(&self) -> Option<String> {
        None
    }
    /// Start or stop a shared Wi-Fi Hotspot with a secure passphrase.
    ///
    /// # Errors
    /// No Wi-Fi adapter available or NetworkManager refused.
    fn toggle_hotspot(&self) -> Res<String> {
        Err(SettingError::new("Wi-Fi hotspot is not available"))
    }
    /// All adapters on this machine that can share Internet (Wi-Fi, Thunderbolt, USB, Ethernet, Bluetooth).
    fn share_adapters(&self) -> Vec<ShareAdapter> {
        Vec::new()
    }
    /// Currently active Internet Connection Sharing sessions across all adapters.
    fn active_shares(&self) -> Vec<ActiveShare> {
        Vec::new()
    }
    /// Start sharing this computer's Internet connection over the adapter & privacy settings in `spec`.
    ///
    /// # Errors
    /// Validation failed, adapter missing, or NetworkManager/BlueZ refused.
    fn start_sharing(&self, _spec: &ShareSpec) -> Res<String> {
        Err(SettingError::new("Internet sharing is not available"))
    }
    /// Stop an active Internet Connection Sharing session cleanly.
    ///
    /// # Errors
    /// NetworkManager or BlueZ refused.
    fn stop_sharing(&self, _share: &ActiveShare) -> Res<String> {
        Err(SettingError::new("stopping Internet sharing is not available"))
    }
    /// Saved Wi-Fi Hotspot profiles (`Guest`, `Private`, and user-created custom profiles).
    fn hotspot_profiles(&self) -> HotspotProfileStore {
        HotspotProfileStore::defaults_for_host("NeoDesk")
    }
    /// Save (create or update) a Wi-Fi Hotspot profile with its security, privacy, and threshold limits.
    ///
    /// # Errors
    /// Validation or disk persistence failed.
    fn save_hotspot_profile(&self, _profile: HotspotProfile) -> Res<String> {
        Err(SettingError::new("saving hotspot profiles is not available"))
    }
    /// Delete a custom Wi-Fi Hotspot profile by `id` (built-in `Guest` / `Private` cannot be deleted).
    ///
    /// # Errors
    /// Profile is built-in or does not exist.
    fn delete_hotspot_profile(&self, _id: &str) -> Res<String> {
        Err(SettingError::new("deleting hotspot profiles is not available"))
    }
    /// Activate a saved Wi-Fi Hotspot profile (applying firewall zone, AP isolation, band, and `tc` speed caps).
    ///
    /// # Errors
    /// No AP-capable Wi-Fi adapter or NetworkManager refused.
    fn start_hotspot_profile(&self, _profile: &HotspotProfile) -> Res<String> {
        Err(SettingError::new("starting hotspot profiles is not available"))
    }
}

/// What a finished change tells the user.
pub type Done = Rc<dyn Fn(&str)>;

/// The changes NetworkManager finishes later, and what is said when one succeeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Activating a connection.
    Connect,
    /// Deactivating one.
    Disconnect,
    /// Deleting one.
    Forget,
    /// Saving edited settings.
    Save,
}

impl Change {
    /// What is said when it worked.
    #[must_use]
    pub fn done(self) -> &'static str {
        match self {
            Self::Connect => "Connected",
            Self::Disconnect => "Disconnected",
            Self::Forget => "Forgotten",
            Self::Save => "Saved",
        }
    }

    /// What is said when it failed (libnm hands back the service's own words).
    #[must_use]
    pub fn failed(self, error: &CallError) -> String {
        let what = match self {
            Self::Connect => "Connect",
            Self::Disconnect => "Disconnect",
            Self::Forget => "Forget",
            Self::Save => "Save",
        };
        format!("{what} failed: {}", error.plain())
    }
}

fn report<T>(on_done: &Done, change: Change, result: Result<T, CallError>) {
    match result {
        Ok(_) => on_done(change.done()),
        Err(err) => on_done(&change.failed(&err)),
    }
}

// Validation ------------------------------------------------------------------------------------------------------

/// A network name has 1 to 32 bytes (not only white space).
///
/// # Errors
/// It does not.
pub fn check_ssid(ssid: &str) -> Res<()> {
    if neodesk_core::pyrepr::strip(ssid).is_empty() || ssid.len() > MAX_SSID_BYTES {
        return Err(SettingError(format!("a network name has 1 to {MAX_SSID_BYTES} bytes")));
    }
    Ok(())
}

/// A new network's password has 8 to 63 characters ("" for an open network).
///
/// # Errors
/// It does not.
pub fn check_psk(password: &str) -> Res<()> {
    if !password.is_empty() && !(MIN_PSK..=MAX_PSK).contains(&password.chars().count()) {
        return Err(SettingError(format!("a Wi-Fi password has {MIN_PSK} to {MAX_PSK} characters")));
    }
    Ok(())
}

/// Fixed addressing as validated: the interface, the gateway and the DNS servers (as Python writes them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixed {
    /// Address and prefix.
    pub interface: Interface,
    /// The gateway.
    pub gateway: Option<Ip>,
    /// DNS servers.
    pub servers: Vec<Ip>,
}

/// Validate fixed addressing before NetworkManager sees it (`_parse_manual`).
///
/// # Errors
/// No address, an address that is not one, or one of the other family.
pub fn parse_manual(manual: Option<&ManualIp>, family: u8) -> Res<Fixed> {
    let strip = neodesk_core::pyrepr::strip;
    let Some(manual) = manual else {
        return Err(SettingError::new("a fixed address needs the address and prefix, e.g. 192.168.1.20/24"));
    };
    let invalid = |err: String| SettingError(format!("not a valid address: {err}"));
    let interface = ipaddr::ip_interface(strip(&manual.address)).map_err(invalid)?;
    let gateway = if strip(&manual.gateway).is_empty() {
        None
    } else {
        Some(ipaddr::ip_address(strip(&manual.gateway)).map_err(invalid)?)
    };
    let joined = manual.dns.replace(',', " ");
    let mut servers = Vec::new();
    for word in neodesk_core::pyrepr::split_whitespace(&joined) {
        servers.push(ipaddr::ip_address(word).map_err(invalid)?);
    }
    let mut wrong: Vec<String> = Vec::new();
    if interface.ip.version() != family {
        wrong.push(interface.python());
    }
    if let Some(gateway) = gateway.as_ref().filter(|g| g.version() != family) {
        wrong.push(gateway.python());
    }
    wrong.extend(servers.iter().filter(|s| s.version() != family).map(Ip::python));
    if !wrong.is_empty() {
        return Err(SettingError(format!("{} is not an IPv{family} address", wrong.join(", "))));
    }
    Ok(Fixed { interface, gateway, servers })
}

/// A device state as the page writes it.
#[must_use]
pub fn state_text(state: u32) -> String {
    let nick = match state {
        nm::DEVICE_STATE_ACTIVATED => return "Connected".to_owned(),
        DEVICE_STATE_UNAVAILABLE => return "Cable unplugged".to_owned(),
        0 => "unknown",
        10 => "unmanaged",
        30 => "disconnected",
        40 => "prepare",
        50 => "config",
        60 => "need-auth",
        70 => "ip-config",
        80 => "ip-check",
        90 => "secondaries",
        110 => "deactivating",
        120 => "failed",
        other => return other.to_string(),
    };
    capitalize(&nick.replace('-', " "))
}

/// Python's `str.capitalize()`.
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
}

/// Networks in range from the access points of each Wi-Fi adapter (`networks`): one per SSID, the active or
/// strongest access point, sorted with the connected one first, then by strength and name.
#[must_use]
pub fn networks_from(adapters: &[(Option<String>, Vec<nm::AccessPoint>)], saved: &[String]) -> Vec<WifiNetwork> {
    let mut best: IndexMap<String, WifiNetwork> = IndexMap::new();
    for (active, points) in adapters {
        for point in points {
            let ssid = point.name();
            if ssid.is_empty() {
                continue;
            }
            let secured = point.wpa_flags != 0 || point.rsn_flags != 0 || point.flags & nm::AP_FLAGS_PRIVACY != 0;
            let network = WifiNetwork {
                strength: point.strength,
                secured,
                active: active.as_deref() == Some(point.path.as_str()),
                saved: saved.contains(&ssid),
                ssid: ssid.clone(),
            };
            let better = best.get(&ssid).is_none_or(|b| (network.active, network.strength) > (b.active, b.strength));
            if better {
                best.insert(ssid, network);
            }
        }
    }
    let mut found: Vec<WifiNetwork> = best.into_values().collect();
    found.sort_by(|a, b| {
        (!a.active, -a.strength, a.ssid.to_lowercase()).cmp(&(!b.active, -b.strength, b.ssid.to_lowercase()))
    });
    found
}

// Reading a profile's settings --------------------------------------------------------------------------------------

fn value_text(value: &Variant<'_>) -> Option<String> {
    match value {
        Variant::Str(text) => Some(text.to_string()),
        Variant::Variant(inner) => value_text(inner),
        _ => None,
    }
}

fn value_bool(value: &Variant<'_>) -> Option<bool> {
    match value {
        Variant::Bool(flag) => Some(*flag),
        Variant::Variant(inner) => value_bool(inner),
        _ => None,
    }
}

fn items<'a>(value: &'a Variant<'a>) -> &'a [Variant<'a>] {
    match value {
        Variant::Array(array) => array.inner(),
        Variant::Variant(inner) => items(inner),
        _ => &[],
    }
}

fn dict_entry<'a>(value: &'a Variant<'a>, key: &str) -> Option<&'a Variant<'a>> {
    match value {
        Variant::Dict(dict) => dict.iter().find(|(k, _)| value_text(k).as_deref() == Some(key)).map(|(_, v)| v),
        Variant::Variant(inner) => dict_entry(inner, key),
        _ => None,
    }
}

fn bytes(value: &Variant<'_>) -> Option<Vec<u8>> {
    items(value).iter().map(|v| if let Variant::U8(b) = v { Some(*b) } else { None }).collect()
}

fn text_of(props: Option<&dbus::Props>, key: &str) -> Option<String> {
    props?.get(key).and_then(|v| value_text(v))
}

/// The SSID a profile is for ("" without one).
#[must_use]
pub fn profile_ssid(profile: &nm::Profile) -> String {
    profile.wireless_ssid().map_or_default(|s| nm::ssid_to_utf8(&s))
}

fn ip_name(family: u8) -> &'static str {
    if family == IPV4 { "ipv4" } else { "ipv6" }
}

/// (address, prefix) of each address, as libnm reads them (`address-data`, else the legacy `addresses`).
fn addresses(props: &dbus::Props, family: u8) -> Vec<(String, i64)> {
    if let Some(data) = props.get("address-data") {
        return items(data)
            .iter()
            .filter_map(|entry| {
                let address = dict_entry(entry, "address").and_then(value_text)?;
                let prefix = dict_entry(entry, "prefix").and_then(dbus::value_integer).unwrap_or(0);
                Some((ipaddr::canonical(&address), prefix))
            })
            .collect();
    }
    let Some(legacy) = props.get("addresses") else { return Vec::new() };
    items(legacy).iter().filter_map(|entry| legacy_address(entry, family).map(|(a, p, _)| (a, p))).collect()
}

/// A legacy address: (address, prefix, gateway).
fn legacy_address(entry: &Variant<'_>, family: u8) -> Option<(String, i64, String)> {
    if family == IPV4 {
        let parts: Vec<i64> = items(entry).iter().filter_map(dbus::value_integer).collect();
        let (address, prefix, gateway) = (*parts.first()?, *parts.get(1)?, parts.get(2).copied().unwrap_or(0));
        let as_u32 = |n: i64| u32::try_from(n).unwrap_or(0);
        let gateway = if gateway == 0 { String::new() } else { ipaddr::from_legacy_v4(as_u32(gateway)) };
        return Some((ipaddr::from_legacy_v4(as_u32(address)), prefix, gateway));
    }
    let Variant::Structure(structure) = entry else { return None };
    let fields = structure.fields();
    let address = ipaddr::from_bytes_v6(&bytes(fields.first()?)?)?;
    let prefix = fields.get(1).and_then(dbus::value_integer).unwrap_or(0);
    let gateway = fields.get(2).and_then(bytes).and_then(|b| ipaddr::from_bytes_v6(&b)).unwrap_or_default();
    let gateway = if gateway == "::" { String::new() } else { gateway };
    Some((address, prefix, gateway))
}

fn dns_servers(props: &dbus::Props, family: u8) -> Vec<String> {
    if let Some(data) = props.get("dns-data") {
        return items(data).iter().filter_map(value_text).map(|s| ipaddr::canonical(&s)).collect();
    }
    let Some(legacy) = props.get("dns") else { return Vec::new() };
    items(legacy)
        .iter()
        .filter_map(|server| {
            if family == IPV4 {
                dbus::value_integer(server).and_then(|n| u32::try_from(n).ok()).map(ipaddr::from_legacy_v4)
            } else {
                bytes(server).and_then(|b| ipaddr::from_bytes_v6(&b))
            }
        })
        .collect()
}

fn gateway(props: &dbus::Props, family: u8) -> String {
    if let Some(gateway) = props.get("gateway").and_then(|v| value_text(v)).filter(|g| !g.is_empty()) {
        return ipaddr::canonical(&gateway);
    }
    if props.contains_key("address-data") {
        return String::new();
    }
    props
        .get("addresses")
        .and_then(|legacy| items(legacy).first().and_then(|first| legacy_address(first, family)))
        .map_or_default(|(_, _, gateway)| gateway)
}

/// A profile's addressing for `family` (`_ip_config`).
#[must_use]
pub fn ip_config(settings: &nm::Settings, family: u8) -> IpConfig {
    let Some(props) = settings.get(ip_name(family)) else { return IpConfig::new("auto") };
    let method = text_of(Some(props), "method").filter(|m| !m.is_empty()).unwrap_or_else(|| "auto".to_owned());
    let found = addresses(props, family);
    let Some((address, prefix)) = found.first().filter(|_| method == "manual") else {
        return IpConfig { method, manual: None };
    };
    let manual = ManualIp {
        address: format!("{address}/{prefix}"),
        gateway: gateway(props, family),
        dns: dns_servers(props, family).join(" "),
    };
    IpConfig { method, manual: Some(manual) }
}

/// A profile's settings as the page shows them (`details`).
#[must_use]
pub fn details_of(settings: &nm::Settings) -> Details {
    let base = settings.get("connection");
    let wifi = settings.get(WIRELESS);
    let autoconnect = base.and_then(|b| b.get("autoconnect")).and_then(|v| value_bool(v)).unwrap_or(true);
    let metered_value = base.and_then(|b| b.get("metered")).and_then(|v| dbus::value_integer(v)).unwrap_or(0);
    let metered = METERED.iter().find(|(_, v)| *v == metered_value).map_or("unknown", |(k, _)| k);
    let raw_zone = text_of(base, "zone").unwrap_or_default();
    let zone = if nm::is_private_zone(&raw_zone) {
        nm::ZONE_PRIVATE.to_owned()
    } else if raw_zone == nm::ZONE_PUBLIC {
        nm::ZONE_PUBLIC.to_owned()
    } else {
        String::new()
    };
    let cloned = text_of(wifi, "assigned-mac-address")
        .or_else(|| wifi.and_then(|w| w.get("cloned-mac-address")).and_then(|v| bytes(v)).map(|b| nm::hwaddr_ntoa(&b)))
        .unwrap_or_default();
    Details {
        autoconnect,
        metered: metered.to_owned(),
        zone,
        mac_policy: if MAC_POLICIES.contains(&cloned.as_str()) { cloned } else { String::new() },
        proxy: text_of(settings.get("proxy"), "pac-url").unwrap_or_default(),
        ip4: ip_config(settings, IPV4),
        ip6: ip_config(settings, IPV6),
    }
}

// Editing a profile's settings ---------------------------------------------------------------------------------------

fn owned(value: Variant<'_>) -> Res<OwnedVariant> {
    value.try_into_owned().map_err(|err| SettingError(err.to_string()))
}

fn text_value(text: &str) -> OwnedVariant {
    OwnedVariant::from(Str::from(text.to_owned()))
}

fn setting_mut<'a>(settings: &'a mut nm::Settings, name: &str) -> &'a mut dbus::Props {
    settings.entry(name.to_owned()).or_default()
}

/// Set `family`'s method and its fixed addressing (none: no address, gateway or DNS servers).
///
/// The address goes without its zone (Python's `IPv6Interface.ip` drops it); a gateway or DNS server keeps its
/// zone, and [`verify`] refuses it as libnm does.
///
/// # Errors
/// A value cannot be written.
pub fn apply_ip(settings: &mut nm::Settings, family: u8, method: &str, fixed: Option<&Fixed>) -> Res<()> {
    let props = setting_mut(settings, ip_name(family));
    props.insert("method".to_owned(), text_value(method));
    for key in ["addresses", "address-data", "dns", "dns-data", "gateway"] {
        props.remove(key);
    }
    let Some(fixed) = fixed else { return Ok(()) };
    let entry: HashMap<String, Variant<'static>> = [
        ("address".to_owned(), Variant::from(fixed.interface.ip.without_zone().ntop())),
        ("prefix".to_owned(), Variant::from(fixed.interface.prefix)),
    ]
    .into_iter()
    .collect();
    props.insert("address-data".to_owned(), owned(Variant::from(vec![entry]))?);
    if let Some(gateway) = &fixed.gateway {
        props.insert("gateway".to_owned(), text_value(&gateway.ntop()));
    }
    if !fixed.servers.is_empty() {
        let servers: Vec<String> = fixed.servers.iter().map(Ip::ntop).collect();
        props.insert("dns-data".to_owned(), owned(Variant::from(servers))?);
    }
    Ok(())
}

/// Join automatically.
pub fn apply_autoconnect(settings: &mut nm::Settings, enabled: bool) {
    setting_mut(settings, "connection").insert("autoconnect".to_owned(), OwnedVariant::from(enabled));
}

/// Metered (an `NMMetered` value).
pub fn apply_metered(settings: &mut nm::Settings, value: i32) {
    setting_mut(settings, "connection").insert("metered".to_owned(), OwnedVariant::from(value));
}

/// Firewall zone (`""` for default, `"public"`, or `"home"`).
pub fn apply_zone(settings: &mut nm::Settings, zone: &str) {
    let conn = setting_mut(settings, "connection");
    if zone.is_empty() {
        conn.remove("zone");
    } else {
        conn.insert("zone".to_owned(), text_value(zone));
    }
}

/// The Wi-Fi hardware address policy ("" for NetworkManager's default).
///
/// # Errors
/// Not a Wi-Fi connection.
pub fn apply_mac_policy(settings: &mut nm::Settings, policy: &str) -> Res<()> {
    let Some(wifi) = settings.get_mut(WIRELESS) else {
        return Err(SettingError::new("only Wi-Fi connections have this setting"));
    };
    wifi.remove("cloned-mac-address");
    if policy.is_empty() {
        wifi.remove("assigned-mac-address");
    } else {
        wifi.insert("assigned-mac-address".to_owned(), text_value(policy));
    }
    Ok(())
}

/// A proxy auto-configuration URL ("" for no proxy).
pub fn apply_proxy(settings: &mut nm::Settings, url: &str) {
    let proxy = setting_mut(settings, "proxy");
    proxy.insert("method".to_owned(), OwnedVariant::from(if url.is_empty() { PROXY_NONE } else { PROXY_AUTO }));
    if url.is_empty() {
        proxy.remove("pac-url");
    } else {
        proxy.insert("pac-url".to_owned(), text_value(url));
    }
}

fn texts(props: &dbus::Props, key: &str) -> Vec<String> {
    props.get(key).map_or_default(|v| items(v).iter().filter_map(value_text).collect())
}

/// The checks libnm's `nm_connection_verify` makes that an edit Settings makes can fail, in libnm's order; the
/// first problem, as libnm words it.
///
/// The rest of the connection is as NetworkManager saved it, so it already passed NetworkManager's own checks.
#[must_use]
pub fn verify(settings: &nm::Settings) -> Option<String> {
    let kind = text_of(settings.get("connection"), "type").unwrap_or_default();
    if kind == "wireguard" {
        for family in [IPV4, IPV6] {
            if text_of(settings.get(ip_name(family)), "method").as_deref() == Some("auto") {
                return Some(format!("{}.method: method \"auto\" is not supported for WireGuard", ip_name(family)));
            }
        }
    }
    for family in [IPV4, IPV6] {
        let name = ip_name(family);
        let Some(props) = settings.get(name) else { continue };
        let servers = if props.contains_key("dns-data") { texts(props, "dns-data") } else { Vec::new() };
        for (index, server) in servers.iter().enumerate() {
            let uri = server.contains("://");
            if server.contains('%') && !uri && !ipaddr::is_plain(server, family) {
                return Some(format!(
                    "{name}.dns: {}. DNS server address is invalid: \"{server}\" is not a valid IP address or a \
                     supported URI",
                    index + 1
                ));
            }
        }
        let gateway = text_of(Some(props), "gateway").filter(|g| !g.is_empty());
        if let Some(gateway) = &gateway {
            if !ipaddr::is_plain(gateway, family) {
                return Some(format!("{name}.gateway: gateway is invalid"));
            }
            if props.get("never-default").and_then(|v| value_bool(v)) == Some(true) {
                return Some(format!("{name}.gateway: a gateway is incompatible with 'never-default'"));
            }
        }
        if text_of(Some(props), "method").as_deref() == Some("disabled") {
            if !servers.is_empty() {
                return Some(format!("{name}.dns: this property is not allowed for 'method=disabled'"));
            }
            if !texts(props, "dns-search").is_empty() {
                return Some(format!("{name}.dns-search: this property is not allowed for 'method=disabled'"));
            }
        }
    }
    let proxy = settings.get("proxy")?;
    let method = proxy.get("method").and_then(|v| dbus::value_integer(v)).unwrap_or(i64::from(PROXY_NONE));
    if method == i64::from(PROXY_NONE) {
        for key in ["pac-url", "pac-script"] {
            if text_of(Some(proxy), key).is_some_and(|v| !v.is_empty()) {
                return Some(format!("proxy.{key}: this property is not allowed for method none"));
            }
        }
    }
    None
}

/// The settings `add_and_activate` sends for a new Wi-Fi network (what libnm serialises for the connection the
/// Python page built).
///
/// # Errors
/// A value cannot be written.
pub fn new_wifi(ssid: &str, password: &str, hidden: bool) -> Res<nm::Settings> {
    let mut wifi = dbus::Props::new();
    wifi.insert("ssid".to_owned(), owned(Variant::from(ssid.as_bytes().to_vec()))?);
    wifi.insert("mac-address-denylist".to_owned(), owned(Variant::from(Vec::<String>::new()))?);
    if hidden {
        wifi.insert("hidden".to_owned(), OwnedVariant::from(true));
    }
    let mut settings = nm::Settings::new();
    if !password.is_empty() {
        wifi.insert("security".to_owned(), text_value(SECURITY));
        let mut security = dbus::Props::new();
        security.insert("key-mgmt".to_owned(), text_value("wpa-psk"));
        security.insert("psk".to_owned(), text_value(password));
        settings.insert(SECURITY.to_owned(), security);
    }
    settings.insert(WIRELESS.to_owned(), wifi);
    Ok(settings)
}

/// The settings `add_and_activate` sends for an Enterprise WPA2/WPA3 802.1X Wi-Fi network (`wpa-eap` + `802-1x`).
///
/// # Errors
/// Invalid SSID, empty identity/password, unsupported EAP method, or serialization failure.
pub fn new_enterprise_wifi(
    ssid: &str,
    identity: &str,
    password: &str,
    eap: &str,
    phase2_auth: &str,
    hidden: bool,
) -> Res<nm::Settings> {
    check_ssid(ssid)?;
    let identity = identity.trim();
    if identity.is_empty() {
        return Err(SettingError::new("enter a username / identity for 802.1X"));
    }
    if password.is_empty() {
        return Err(SettingError::new("enter a password for 802.1X"));
    }
    if !matches!(eap, "peap" | "ttls") {
        return Err(SettingError(format!("unsupported EAP method '{eap}' (expected peap or ttls)")));
    }
    if !matches!(phase2_auth, "mschapv2" | "pap" | "gtc") {
        return Err(SettingError(format!("unsupported inner authentication '{phase2_auth}'")));
    }
    let mut wifi = dbus::Props::new();
    wifi.insert("ssid".to_owned(), owned(Variant::from(ssid.as_bytes().to_vec()))?);
    wifi.insert("mac-address-denylist".to_owned(), owned(Variant::from(Vec::<String>::new()))?);
    wifi.insert("security".to_owned(), text_value(SECURITY));
    if hidden {
        wifi.insert("hidden".to_owned(), OwnedVariant::from(true));
    }
    let mut security = dbus::Props::new();
    security.insert("key-mgmt".to_owned(), text_value("wpa-eap"));
    let mut dot1x = dbus::Props::new();
    dot1x.insert("eap".to_owned(), owned(Variant::from(vec![eap.to_owned()]))?);
    dot1x.insert("phase2-auth".to_owned(), text_value(phase2_auth));
    dot1x.insert("identity".to_owned(), text_value(identity));
    dot1x.insert("password".to_owned(), text_value(password));
    dot1x.insert("system-ca-certs".to_owned(), OwnedVariant::from(true));
    let mut settings = nm::Settings::new();
    settings.insert(WIRELESS.to_owned(), wifi);
    settings.insert(SECURITY.to_owned(), security);
    settings.insert("802-1x".to_owned(), dot1x);
    Ok(settings)
}

/// How a network is joined.
#[derive(Debug, Clone, PartialEq)]
pub enum Join {
    /// With its saved connection (at this object path), through the access point.
    Activate {
        /// The saved connection.
        profile: String,
        /// The access point (None: not in range).
        point: Option<String>,
    },
    /// With a new connection of these settings.
    Add {
        /// The new connection.
        settings: nm::Settings,
        /// The access point.
        point: Option<String>,
    },
    /// With a new connection, once the saved one (a new password for it) is deleted.
    Replace {
        /// The saved connection.
        profile: String,
        /// The new connection.
        settings: nm::Settings,
        /// The access point.
        point: Option<String>,
    },
}

/// The strongest access point of `ssid` among `points` (the first of equals; None: not in range, e.g. hidden).
#[must_use]
pub fn strongest(points: &[nm::AccessPoint], ssid: &str) -> Option<String> {
    let mut best: Option<&nm::AccessPoint> = None;
    for point in points.iter().filter(|p| p.name() == ssid) {
        if best.is_none_or(|b| point.strength > b.strength) {
            best = Some(point);
        }
    }
    best.map(|p| p.path.clone())
}

/// How `connect_wifi` joins `ssid` through `adapter` (its path and access points; None: no Wi-Fi adapter), given
/// the saved `connections`: the adapter and the [`Join`].
///
/// # Errors
/// Not a network name, no Wi-Fi adapter, or not a password, checked in the Python page's order.
pub fn plan_join(
    ssid: &str,
    password: &str,
    hidden: bool,
    adapter: Option<&(String, Vec<nm::AccessPoint>)>,
    connections: &[nm::Profile],
) -> Res<(String, Join)> {
    check_ssid(ssid)?;
    let Some((device, points)) = adapter else { return Err(SettingError::new("there is no Wi-Fi adapter")) };
    let saved = connections.iter().find(|c| profile_ssid(c) == ssid);
    let point = strongest(points, ssid);
    if let Some(saved) = saved.filter(|_| password.is_empty()) {
        return Ok((device.clone(), Join::Activate { profile: saved.path.clone(), point }));
    }
    check_psk(password)?;
    let settings = new_wifi(ssid, password, hidden)?;
    let join = match saved {
        None => Join::Add { settings, point },
        Some(saved) => Join::Replace { profile: saved.path.clone(), settings, point },
    };
    Ok((device.clone(), join))
}

// The real backend ----------------------------------------------------------------------------------------------------

/// NetworkManager for Settings.
pub struct Network {
    home: PathBuf,
    nm: Rc<Nm>,
    system: gio::DBusConnection,
    on_done: Done,
}

impl Network {
    /// NetworkManager as `nm` follows it, set through `system` (the system bus); `~` in typed paths means `home`.
    #[must_use]
    pub fn new(home: &Path, nm: Rc<Nm>, system: gio::DBusConnection, on_done: Done) -> Self {
        Self { home: home.to_owned(), nm, system, on_done }
    }

    /// The followed NetworkManager.
    #[must_use]
    pub fn nm(&self) -> &Rc<Nm> {
        &self.nm
    }

    /// The system bus (the password agent is exported there).
    #[must_use]
    pub fn system(&self) -> &gio::DBusConnection {
        &self.system
    }

    /// What finished changes tell the user.
    #[must_use]
    pub fn on_done(&self) -> Done {
        Rc::clone(&self.on_done)
    }

    fn wifi_devices(&self) -> Vec<nm::Device> {
        self.nm.devices().into_iter().filter(|d| d.device_type == nm::DEVICE_TYPE_WIFI).collect()
    }

    fn connection(&self, uuid: &str) -> Res<nm::Profile> {
        self.nm
            .connections()
            .into_iter()
            .find(|c| c.uuid() == uuid)
            .ok_or_else(|| SettingError::new("that connection no longer exists"))
    }

    fn points(&self, device: &nm::Device) -> Vec<nm::AccessPoint> {
        device.access_points.iter().filter_map(|p| self.nm.access_point(p)).collect()
    }

    fn spawn_change(&self, change: Change, task: impl Future<Output = Result<(), CallError>> + 'static) {
        let on_done = Rc::clone(&self.on_done);
        dbus::spawn(async move { report(&on_done, change, task.await) });
    }

    fn activate(&self, profile: String, device: Option<String>, point: Option<String>) {
        let nm = Rc::clone(&self.nm);
        self.spawn_change(Change::Connect, async move {
            nm.activate(&profile, device.as_deref(), point.as_deref()).await.map(|_| ())
        });
    }

    fn add_and_activate(nm: Rc<Nm>, on_done: &Done, settings: nm::Settings, device: String, point: Option<String>) {
        let on_done = Rc::clone(on_done);
        dbus::spawn(async move {
            let added = nm.add_and_activate(settings, &device, point.as_deref().unwrap_or("/")).await;
            report(&on_done, Change::Connect, added);
        });
    }

    /// Check `edit`, apply it to a copy of a saved connection, and save it only if NetworkManager would accept it.
    ///
    /// The cached connection is never changed here: it is read again when NetworkManager reports the saved
    /// connection, so a refused or failed edit never lingers in what Settings shows.
    fn save(&self, uuid: &str, edit: Edit) -> Res<()> {
        let checked = edit.check()?;
        let profile = self.connection(uuid)?;
        let edited = edited(&profile.settings, &checked)?;
        let nm = Rc::clone(&self.nm);
        self.spawn_change(Change::Save, async move { nm.update2(&profile.path, edited, UPDATE2_TO_DISK).await });
        Ok(())
    }
}

/// A change to a saved connection's settings, as the page asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// The IP method of a family and, for manual, the fixed addressing.
    Ip(u8, String, Option<ManualIp>),
    /// Join automatically.
    Autoconnect(bool),
    /// A [`METERED`] key.
    Metered(String),
    /// A [`ZONES`] firewall profile key.
    Zone(String),
    /// A [`MAC_POLICIES`] entry or "".
    MacPolicy(String),
    /// A proxy auto-configuration URL ("" for none).
    Proxy(String),
}

/// An [`Edit`] whose values were checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The method and the validated fixed addressing.
    Ip(u8, String, Option<Fixed>),
    /// Join automatically.
    Autoconnect(bool),
    /// An `NMMetered` value.
    Metered(i32),
    /// A firewall zone (`""`, `"public"`, or `"home"`).
    Zone(String),
    /// A policy or "".
    MacPolicy(String),
    /// A URL or "".
    Proxy(String),
}

impl Edit {
    /// The values checked before anything is sent (the Python page's checks, in its order).
    ///
    /// # Errors
    /// A value the page refuses.
    pub fn check(self) -> Res<Checked> {
        Ok(match self {
            Self::Ip(family, method, manual) => {
                if !IP_METHODS.contains(&method.as_str()) {
                    return Err(SettingError(format!("the address method must be one of {}", IP_METHODS.join(", "))));
                }
                let fixed = if method == "manual" { Some(parse_manual(manual.as_ref(), family)?) } else { None };
                Checked::Ip(family, method, fixed)
            }
            Self::Autoconnect(enabled) => Checked::Autoconnect(enabled),
            Self::Metered(value) => {
                let Some((_, metered)) = METERED.iter().find(|(k, _)| *k == value) else {
                    let keys: Vec<&str> = METERED.iter().map(|(k, _)| *k).collect();
                    return Err(SettingError(format!("metered must be one of {}", keys.join(", "))));
                };
                Checked::Metered(i32::try_from(*metered).unwrap_or(0))
            }
            Self::Zone(zone) => {
                if !ZONES.contains(&zone.as_str()) {
                    return Err(SettingError::new("network profile must be default, public, or private (home)"));
                }
                Checked::Zone(zone)
            }
            Self::MacPolicy(policy) => {
                if !policy.is_empty() && !MAC_POLICIES.contains(&policy.as_str()) {
                    return Err(SettingError(format!("MAC address must be one of {}", MAC_POLICIES.join(", "))));
                }
                Checked::MacPolicy(policy)
            }
            Self::Proxy(pac_url) => {
                let url = neodesk_core::pyrepr::strip(&pac_url).to_owned();
                if !url.is_empty() && !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(SettingError::new(
                        "the proxy configuration address must start with http:// or https://",
                    ));
                }
                Checked::Proxy(url)
            }
        })
    }
}

/// `settings` with `change` applied, if NetworkManager would accept the result.
///
/// # Errors
/// The change does not fit the connection (a Wi-Fi setting on a VPN), or libnm's checks refuse the result.
pub fn edited(settings: &nm::Settings, change: &Checked) -> Res<nm::Settings> {
    let mut edited = settings.clone();
    match change {
        Checked::Ip(family, method, fixed) => apply_ip(&mut edited, *family, method, fixed.as_ref())?,
        Checked::Autoconnect(enabled) => apply_autoconnect(&mut edited, *enabled),
        Checked::Metered(value) => apply_metered(&mut edited, *value),
        Checked::Zone(zone) => apply_zone(&mut edited, zone),
        Checked::MacPolicy(policy) => apply_mac_policy(&mut edited, policy)?,
        Checked::Proxy(url) => apply_proxy(&mut edited, url),
    }
    if let Some(problem) = verify(&edited) {
        return Err(SettingError(format!("{REFUSED}{problem}")));
    }
    Ok(edited)
}

fn read_pipe(pipe: Option<impl std::io::Read>) -> String {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Run `program` with `args`, at most `timeout`: (succeeded, stdout, stderr), None when it did not answer.
fn run_for(program: &Path, args: &[&str], timeout: Duration) -> std::io::Result<Option<(bool, String, String)>> {
    let mut child =
        Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let out = std::thread::spawn(move || read_pipe(stdout));
    let err = std::thread::spawn(move || read_pipe(stderr));
    let Some(status) = child.wait_timeout(timeout)? else {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(None);
    };
    Ok(Some((status.success(), out.join().unwrap_or_default(), err.join().unwrap_or_default())))
}

/// Normalize legacy `.ovpn` profiles for `OpenVPN` 2.6+ on NeoDesk OS (Arch Linux base):
/// - Rewrites Debian/Ubuntu-only `group nogroup` to `group nobody` so `openvpn` starts cleanly.
/// - When a legacy `cipher <C>` directive is specified without `data-ciphers`, appends
///   `data-ciphers AES-256-GCM:AES-128-GCM:CHACHA20-POLY1305:<C>` and `data-ciphers-fallback <C>`
///   (before any inline PEM `<ca>`/`<cert>`/`<key>` block) so older consumer/router VPN servers
///   negotiate cleanly instead of failing with `OPTIONS ERROR: failed to negotiate cipher`.
///
/// Inline PEM/key blocks (`<tag>...</tag>`) are never altered. Returns `(content, changed)`.
#[must_use]
pub fn normalize_ovpn_for_modern_openvpn(raw: &str) -> (String, bool) {
    let mut lines: Vec<String> = Vec::new();
    let mut changed = false;
    let mut inside_block = false;
    let mut has_data_ciphers = false;
    let mut has_fallback = false;
    let mut legacy_cipher: Option<String> = None;
    let mut first_block_idx: Option<usize> = None;

    for raw_line in raw.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if inside_block {
            if trimmed.starts_with("</") && trimmed.ends_with('>') {
                inside_block = false;
            }
            lines.push(line.to_owned());
            continue;
        }
        if trimmed.starts_with('<') && trimmed.ends_with('>') && !trimmed.starts_with("</") {
            inside_block = true;
            first_block_idx.get_or_insert(lines.len());
            lines.push(line.to_owned());
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            lines.push(line.to_owned());
            continue;
        }
        let mut tokens = trimmed.split_whitespace();
        let directive = tokens.next().unwrap_or("");
        let arg = tokens.next();
        if directive.eq_ignore_ascii_case("group") && arg.is_some_and(|g| g.eq_ignore_ascii_case("nogroup")) {
            lines.push("group nobody".to_owned());
            changed = true;
            continue;
        }
        if directive.eq_ignore_ascii_case("data-ciphers") {
            has_data_ciphers = true;
        } else if directive.eq_ignore_ascii_case("data-ciphers-fallback") {
            has_fallback = true;
        } else if directive.eq_ignore_ascii_case("cipher")
            && let Some(cipher) = arg
            && !cipher.is_empty()
        {
            legacy_cipher = Some(cipher.to_owned());
        }
        lines.push(line.to_owned());
    }

    if let Some(cipher) = legacy_cipher {
        let mut additions = Vec::new();
        if !has_data_ciphers {
            let defaults = "AES-256-GCM:AES-128-GCM:CHACHA20-POLY1305";
            let list = if defaults.split(':').any(|c| c.eq_ignore_ascii_case(&cipher)) {
                defaults.to_owned()
            } else {
                format!("{defaults}:{cipher}")
            };
            additions.push(format!("data-ciphers {list}"));
        }
        if !has_fallback {
            additions.push(format!("data-ciphers-fallback {cipher}"));
        }
        if !additions.is_empty() {
            let at = first_block_idx.unwrap_or(lines.len());
            lines.splice(at..at, additions);
            changed = true;
        }
    }

    let mut out = lines.join("\n");
    if raw.ends_with('\n') || !out.is_empty() {
        out.push('\n');
    }
    (out, changed)
}

/// RAII cleanup guard for a private temporary directory holding a normalized `.ovpn` copy.
struct TempVpnDir(PathBuf);

impl Drop for TempVpnDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stage a normalized `.ovpn` copy inside a `0700` temp directory (with `0600` file mode and the same
/// basename so `nmcli` preserves the original profile name) when [`normalize_ovpn_for_modern_openvpn`]
/// rewrote any legacy `OpenVPN` directives.
fn stage_normalized_ovpn(path: &Path) -> Option<(PathBuf, TempVpnDir)> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let raw = std::fs::read_to_string(path).ok()?;
    let (normalized, changed) = normalize_ovpn_for_modern_openvpn(&raw);
    if !changed {
        return None;
    }
    let file_name = path.file_name()?;
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("neodesk-ovpn-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    let guard = TempVpnDir(dir.clone());
    let staged = dir.join(file_name);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&staged).ok()?;
    file.write_all(normalized.as_bytes()).ok()?;
    Some((staged, guard))
}

/// Import an `OpenVPN` (.ovpn) or `WireGuard` (.conf) file with nmcli (`import_vpn`).
///
/// # Errors
/// Not an absolute path, not a VPN file, nmcli missing, refusing or not answering.
pub fn import_vpn(path_text: &str, home: &Path) -> Res<String> {
    import_vpn_with(path_text, home, "nmcli", IMPORT_TIMEOUT)
}

/// [`import_vpn`] with `nmcli` (a name looked up on `PATH`, or a path) and `timeout` (tests pass their own).
///
/// # Errors
/// As [`import_vpn`].
pub fn import_vpn_with(path_text: &str, home: &Path, nmcli: &str, timeout: Duration) -> Res<String> {
    let strip = neodesk_core::pyrepr::strip;
    let path =
        neodesk_core::config::expand_home(strip(path_text), home).map_err(|err| SettingError(err.to_string()))?;
    let suffix = path.extension().map_or_default(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    let kind = IMPORT_TYPES.iter().find(|(s, _)| *s == suffix).map(|(_, k)| *k);
    let Some(kind) = kind.filter(|_| path.is_file()) else {
        return Err(SettingError::new(
            "choose an existing .ovpn (OpenVPN), .conf (WireGuard), or .pcf (Cisco VPNC) file",
        ));
    };
    let Some(nmcli) = tools::which(nmcli) else { return Err(SettingError::new("nmcli is not installed")) };
    let staged = if kind == "openvpn" { stage_normalized_ovpn(&path) } else { None };
    let import_path = staged.as_ref().map_or(path.as_path(), |(p, _)| p.as_path());
    let file = import_path.to_string_lossy().into_owned();
    let args = ["connection", "import", "type", kind, "file", file.as_str()];
    let failed = |reason: &str| SettingError(format!("the VPN was not imported: {reason}"));
    match run_for(&nmcli, &args, timeout) {
        Err(err) => Err(failed(&err.to_string())),
        Ok(None) => Err(failed("nmcli did not answer")),
        Ok(Some((false, out, err))) => Err(failed(if strip(&err).is_empty() { strip(&out) } else { strip(&err) })),
        Ok(Some((true, _, _))) => Ok(format!("Imported {}", path.file_stem().map_or_default(|s| s.to_string_lossy()))),
    }
}

/// Human-friendly protocol label from NetworkManager's `connection.type` and `vpn.service-type`.
#[must_use]
pub fn vpn_protocol_label(conn_type: &str, service_type: Option<&str>) -> String {
    if conn_type == "wireguard" {
        return "WireGuard".to_owned();
    }
    if conn_type != "vpn" {
        return String::new();
    }
    let svc = service_type.unwrap_or_default().to_ascii_lowercase();
    match svc.rsplit('.').next().unwrap_or_default() {
        "openvpn" => "OpenVPN".to_owned(),
        "strongswan" => "IKEv2 / IPsec".to_owned(),
        "l2tp" => "L2TP / IPsec".to_owned(),
        "openconnect" => "OpenConnect".to_owned(),
        "vpnc" => "Cisco VPNC".to_owned(),
        "pptp" => "PPTP".to_owned(),
        _ => "VPN".to_owned(),
    }
}

fn clean_vpn_field(label: &str, raw: &str) -> Res<String> {
    let trimmed = raw.trim();
    if trimmed.contains('\n') || trimmed.contains('\r') || trimmed.contains('\0') {
        return Err(SettingError(format!("{label} cannot contain line breaks")));
    }
    Ok(trimmed.to_owned())
}

fn push_kv(pairs: &mut Vec<String>, key: &str, val: &str) -> Res<()> {
    if val.contains(',') || val.contains('\n') || val.contains('\r') {
        return Err(SettingError(format!("{key} cannot contain commas or line breaks")));
    }
    pairs.push(format!("{key}={val}"));
    Ok(())
}

fn expand_optional_cert(label: &str, raw: &str, home: &Path) -> Res<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let path = neodesk_core::config::expand_home(trimmed, home).map_err(|err| SettingError(err.to_string()))?;
    if !path.is_file() {
        return Err(SettingError(format!("{label} not found: {}", path.display())));
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Build a `wg-quick`-compatible `WireGuard` `.conf` from `spec` (validated for `nmcli connection import`).
///
/// # Errors
/// Required `WireGuard` fields are missing or invalid.
pub fn build_wireguard_conf(spec: &VpnSetupSpec) -> Res<String> {
    use std::fmt::Write as _;

    let name = clean_vpn_field("Connection name", &spec.name)?;
    let gateway = clean_vpn_field("Server / Endpoint", &spec.gateway)?;
    let priv_key = clean_vpn_field("Private key", &spec.wg_private_key)?;
    let server_pub = clean_vpn_field("Server public key", &spec.wg_server_pubkey)?;
    let addr_raw = clean_vpn_field("Local IP address", &spec.wg_address)?;
    let psk = clean_vpn_field("Preshared key", &spec.psk)?;
    let allowed = clean_vpn_field("Allowed IPs", &spec.wg_allowed_ips)?;

    if name.is_empty() {
        return Err(SettingError::new("enter a connection name first"));
    }
    if gateway.is_empty() {
        return Err(SettingError::new("enter the WireGuard server endpoint (e.g. vpn.example.com:51820)"));
    }
    if priv_key.is_empty() {
        return Err(SettingError::new("enter a WireGuard private key (or click Generate keypair)"));
    }
    if server_pub.is_empty() {
        return Err(SettingError::new("enter the WireGuard server public key"));
    }
    if addr_raw.is_empty() {
        return Err(SettingError::new("enter your local WireGuard IP address (e.g. 10.0.0.2/24)"));
    }
    let mut addresses = Vec::new();
    let mut dns = Vec::new();
    for token in addr_raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if token.contains('/') {
            addresses.push(token);
        } else {
            dns.push(token);
        }
    }
    if addresses.is_empty() {
        return Err(SettingError::new("local WireGuard IP address needs a prefix (e.g. 10.0.0.2/24)"));
    }
    let endpoint = if gateway.contains(':') { gateway } else { format!("{gateway}:51820") };
    let allowed_ips = if allowed.is_empty() { "0.0.0.0/0, ::/0".to_owned() } else { allowed };

    let mut conf = format!("[Interface]\nPrivateKey = {priv_key}\nAddress = {}\n", addresses.join(", "));
    if !dns.is_empty() {
        let _ = writeln!(conf, "DNS = {}", dns.join(", "));
    }
    let _ = writeln!(conf, "\n[Peer]\nPublicKey = {server_pub}\nEndpoint = {endpoint}\nAllowedIPs = {allowed_ips}");
    if !psk.is_empty() {
        let _ = writeln!(conf, "PresharedKey = {psk}");
    }
    conf.push_str("PersistentKeepalive = 25\n");
    Ok(conf)
}

/// Build the `nmcli connection add` argument vector for any non-`WireGuard` VPN protocol in [`VPN_SETUP_KINDS`].
///
/// # Errors
/// Validation failed or an optional certificate path does not exist.
#[allow(clippy::too_many_lines)] // clear per-protocol VPN parameter mapping
pub fn build_nmcli_vpn_args(spec: &VpnSetupSpec, home: &Path) -> Res<Vec<String>> {
    let name = clean_vpn_field("Connection name", &spec.name)?;
    let gateway = clean_vpn_field("Server / Gateway", &spec.gateway)?;
    let username = clean_vpn_field("Username", &spec.username)?;
    let password = clean_vpn_field("Password", &spec.password)?;
    let psk = clean_vpn_field("Pre-shared key / Secret", &spec.psk)?;
    let group = clean_vpn_field("Group / Protocol", &spec.group)?;

    if name.is_empty() {
        return Err(SettingError::new("enter a connection name first"));
    }
    if gateway.is_empty() {
        return Err(SettingError::new("enter the VPN server address first"));
    }

    let ca_cert = expand_optional_cert("CA certificate", &spec.ca_cert, home)?;
    let client_cert = expand_optional_cert("Client certificate", &spec.client_cert, home)?;
    let client_key = expand_optional_cert("Client private key", &spec.client_key, home)?;

    let mut data: Vec<String> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    let vpn_type: &str;

    match spec.kind.as_str() {
        "openvpn" => {
            vpn_type = "openvpn";
            let (proto_tcp, port) = match group.as_str() {
                "tcp-443" => ("yes", "443"),
                "udp-443" => ("no", "443"),
                "tcp-1194" => ("yes", "1194"),
                _ => ("no", "1194"),
            };
            push_kv(&mut data, "remote", &gateway)?;
            push_kv(&mut data, "port", port)?;
            push_kv(&mut data, "proto-tcp", proto_tcp)?;
            push_kv(&mut data, "data-ciphers", "AES-256-GCM:AES-128-GCM:CHACHA20-POLY1305:AES-256-CBC")?;
            let has_cert = client_cert.is_some() || client_key.is_some();
            if client_cert.is_some() != client_key.is_some() {
                return Err(SettingError::new("provide both client certificate and client key, or leave both empty"));
            }
            if !has_cert && username.is_empty() {
                return Err(SettingError::new("enter a username (or choose a client certificate and key)"));
            }
            let conn_type = match (has_cert, !username.is_empty()) {
                (true, true) => "password-tls",
                (true, false) => "tls",
                (false, _) => "password",
            };
            push_kv(&mut data, "connection-type", conn_type)?;
            if let Some(ca) = &ca_cert {
                push_kv(&mut data, "ca", ca)?;
            }
            if let Some(cert) = &client_cert {
                push_kv(&mut data, "cert", cert)?;
            }
            if let Some(key) = &client_key {
                push_kv(&mut data, "key", key)?;
            }
            if !username.is_empty() {
                push_kv(&mut data, "username", &username)?;
                if password.is_empty() {
                    push_kv(&mut data, "password-flags", "2")?;
                } else {
                    push_kv(&mut data, "password-flags", "0")?;
                    push_kv(&mut secrets, "password", &password)?;
                }
            }
        }
        "ikev2" => {
            vpn_type = "strongswan";
            push_kv(&mut data, "address", &gateway)?;
            push_kv(&mut data, "encap", "yes")?;
            push_kv(&mut data, "ipcomp", "no")?;
            push_kv(&mut data, "virtual", "yes")?;
            if let Some(ca) = &ca_cert {
                push_kv(&mut data, "certificate", ca)?;
            }
            if !username.is_empty() {
                push_kv(&mut data, "method", "eap")?;
                push_kv(&mut data, "user", &username)?;
                if password.is_empty() {
                    push_kv(&mut data, "password-flags", "2")?;
                } else {
                    push_kv(&mut data, "password-flags", "0")?;
                    push_kv(&mut secrets, "password", &password)?;
                }
            } else if !psk.is_empty() {
                push_kv(&mut data, "method", "psk")?;
                push_kv(&mut data, "password-flags", "0")?;
                push_kv(&mut secrets, "password", &psk)?;
            } else {
                return Err(SettingError::new("enter a username (EAP) or a pre-shared key (PSK) for IKEv2"));
            }
        }
        "l2tp" => {
            vpn_type = "l2tp";
            if username.is_empty() {
                return Err(SettingError::new("enter a username for L2TP / IPsec"));
            }
            push_kv(&mut data, "gateway", &gateway)?;
            push_kv(&mut data, "user", &username)?;
            if !psk.is_empty() {
                push_kv(&mut data, "ipsec-enabled", "yes")?;
                push_kv(&mut data, "ipsec-psk", &psk)?;
            }
            if password.is_empty() {
                push_kv(&mut data, "password-flags", "2")?;
            } else {
                push_kv(&mut data, "password-flags", "0")?;
                push_kv(&mut secrets, "password", &password)?;
            }
        }
        "openconnect-anyconnect" | "openconnect-gp" | "openconnect-pulse" | "openconnect-fortinet" => {
            vpn_type = "openconnect";
            let proto = match spec.kind.as_str() {
                "openconnect-gp" => "gp",
                "openconnect-pulse" => "pulse",
                "openconnect-fortinet" => "fortinet",
                _ => "anyconnect",
            };
            push_kv(&mut data, "gateway", &gateway)?;
            push_kv(&mut data, "protocol", proto)?;
            push_kv(&mut data, "enable_csd_trojan", "no")?;
            if !username.is_empty() {
                push_kv(&mut data, "username", &username)?;
            }
            if let Some(ca) = &ca_cert {
                push_kv(&mut data, "cacert", ca)?;
            }
        }
        "vpnc" => {
            vpn_type = "vpnc";
            if group.is_empty() {
                return Err(SettingError::new("enter the Cisco VPNC group name"));
            }
            if username.is_empty() {
                return Err(SettingError::new("enter a username for Cisco VPNC"));
            }
            push_kv(&mut data, "IPSec gateway", &gateway)?;
            push_kv(&mut data, "IPSec ID", &group)?;
            push_kv(&mut data, "Xauth username", &username)?;
            if psk.is_empty() {
                push_kv(&mut data, "IPSec secret-flags", "2")?;
            } else {
                push_kv(&mut data, "IPSec secret-flags", "0")?;
                push_kv(&mut secrets, "IPSec secret", &psk)?;
            }
            if password.is_empty() {
                push_kv(&mut data, "Xauth password-flags", "2")?;
            } else {
                push_kv(&mut data, "Xauth password-flags", "0")?;
                push_kv(&mut secrets, "Xauth password", &password)?;
            }
        }
        "pptp" => {
            vpn_type = "pptp";
            if username.is_empty() {
                return Err(SettingError::new("enter a username for PPTP"));
            }
            push_kv(&mut data, "gateway", &gateway)?;
            push_kv(&mut data, "user", &username)?;
            push_kv(&mut data, "require-mppe", "yes")?;
            if !group.is_empty() {
                push_kv(&mut data, "domain", &group)?;
            }
            if password.is_empty() {
                push_kv(&mut data, "password-flags", "2")?;
            } else {
                push_kv(&mut data, "password-flags", "0")?;
                push_kv(&mut secrets, "password", &password)?;
            }
        }
        _ => return Err(SettingError::new("choose a VPN type first")),
    }

    let yes_no = |b: bool| if b { "yes" } else { "no" }.to_owned();
    let mut args = vec![
        "connection".to_owned(),
        "add".to_owned(),
        "type".to_owned(),
        "vpn".to_owned(),
        "vpn-type".to_owned(),
        vpn_type.to_owned(),
        "con-name".to_owned(),
        name,
        "--".to_owned(),
        "connection.autoconnect".to_owned(),
        yes_no(spec.autoconnect),
        "ipv4.never-default".to_owned(),
        yes_no(spec.split_tunnel),
        "ipv6.never-default".to_owned(),
        yes_no(spec.split_tunnel),
        "vpn.data".to_owned(),
        data.join(", "),
    ];
    if !secrets.is_empty() {
        args.push("vpn.secrets".to_owned());
        args.push(secrets.join(", "));
    }
    Ok(args)
}

/// Sanitize a VPN name into a safe Linux interface stem (`<= 15` ASCII chars) for `WireGuard` `.conf` import.
fn wireguard_iface_stem(name: &str) -> String {
    let stem: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(15).collect();
    if stem.is_empty() { "wg-vpn".to_owned() } else { stem }
}

/// Create a VPN connection natively via `nmcli` (`create_vpn`).
///
/// # Errors
/// Validation failed, `nmcli` is missing, or NetworkManager refused.
pub fn create_vpn(spec: &VpnSetupSpec, home: &Path) -> Res<String> {
    create_vpn_with(spec, home, "nmcli", IMPORT_TIMEOUT)
}

/// [`create_vpn`] with injectable `nmcli` path and `timeout` for deterministic testing.
///
/// # Errors
/// As [`create_vpn`].
pub fn create_vpn_with(spec: &VpnSetupSpec, home: &Path, nmcli: &str, timeout: Duration) -> Res<String> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    use std::sync::atomic::{AtomicU64, Ordering};

    static WG_SEQ: AtomicU64 = AtomicU64::new(0);
    let strip = neodesk_core::pyrepr::strip;
    let Some(nmcli_bin) = tools::which(nmcli) else {
        return Err(SettingError::new("nmcli is not installed"));
    };
    let failed = |reason: &str| SettingError(format!("the VPN could not be created: {reason}"));

    if spec.kind == "wireguard" {
        let conf = build_wireguard_conf(spec)?;
        let name = spec.name.trim().to_owned();
        let iface = wireguard_iface_stem(&name);
        let id = WG_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("neodesk-wg-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|err| failed(&err.to_string()))?;
        let _guard = TempVpnDir(dir.clone());
        let staged = dir.join(format!("{iface}.conf"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)
            .map_err(|err| failed(&err.to_string()))?;
        file.write_all(conf.as_bytes()).map_err(|err| failed(&err.to_string()))?;
        drop(file);

        let staged_s = staged.to_string_lossy().into_owned();
        let import_args = ["connection", "import", "type", "wireguard", "file", staged_s.as_str()];
        match run_for(&nmcli_bin, &import_args, timeout) {
            Err(err) => return Err(failed(&err.to_string())),
            Ok(None) => return Err(failed("nmcli did not answer")),
            Ok(Some((false, out, err))) => {
                return Err(failed(if strip(&err).is_empty() { strip(&out) } else { strip(&err) }));
            }
            Ok(Some((true, _, _))) => {}
        }
        let yes_no = |b: bool| if b { "yes" } else { "no" };
        let modify_args = [
            "connection",
            "modify",
            iface.as_str(),
            "connection.id",
            name.as_str(),
            "connection.autoconnect",
            yes_no(spec.autoconnect),
            "ipv4.never-default",
            yes_no(spec.split_tunnel),
            "ipv6.never-default",
            yes_no(spec.split_tunnel),
        ];
        let _ = run_for(&nmcli_bin, &modify_args, timeout);
        return Ok(format!("Created WireGuard VPN '{name}'"));
    }

    let args = build_nmcli_vpn_args(spec, home)?;
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match run_for(&nmcli_bin, &arg_refs, timeout) {
        Err(err) => Err(failed(&err.to_string())),
        Ok(None) => Err(failed("nmcli did not answer")),
        Ok(Some((false, out, err))) => Err(failed(if strip(&err).is_empty() { strip(&out) } else { strip(&err) })),
        Ok(Some((true, _, _))) => Ok(format!("Created VPN '{}'", spec.name.trim())),
    }
}

/// Generate a fresh `WireGuard` `(private_key, public_key)` pair via `wg`.
///
/// # Errors
/// `wg` is missing or returned an error.
pub fn generate_wireguard_keypair() -> Res<(String, String)> {
    generate_wireguard_keypair_with("wg")
}

/// [`generate_wireguard_keypair`] with an injectable `wg` binary path for unit tests.
///
/// # Errors
/// As [`generate_wireguard_keypair`].
pub fn generate_wireguard_keypair_with(wg: &str) -> Res<(String, String)> {
    use std::io::Write as _;

    let Some(wg_bin) = tools::which(wg) else {
        return Err(SettingError::new("wireguard-tools (wg) is not installed"));
    };
    let priv_out = Command::new(&wg_bin)
        .arg("genkey")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| SettingError(format!("wg genkey failed: {err}")))?;
    if !priv_out.status.success() {
        return Err(SettingError::new("wg genkey failed"));
    }
    let private_key = String::from_utf8_lossy(&priv_out.stdout).trim().to_owned();
    if private_key.is_empty() {
        return Err(SettingError::new("wg genkey produced an empty key"));
    }
    let mut pub_child = Command::new(&wg_bin)
        .arg("pubkey")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| SettingError(format!("wg pubkey failed: {err}")))?;
    if let Some(mut stdin) = pub_child.stdin.take() {
        let _ = stdin.write_all(private_key.as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    let pub_out = pub_child.wait_with_output().map_err(|err| SettingError(format!("wg pubkey failed: {err}")))?;
    if !pub_out.status.success() {
        return Err(SettingError::new("wg pubkey failed"));
    }
    let public_key = String::from_utf8_lossy(&pub_out.stdout).trim().to_owned();
    if public_key.is_empty() {
        return Err(SettingError::new("wg pubkey produced an empty key"));
    }
    Ok((private_key, public_key))
}

/// Classify a Linux network interface's physical bus from `sys_net` (`/sys/class/net`) for Internet Sharing.
///
/// Filters out loopback, internal Apple T2 iBridge (`t2bce_vhci`), and NeoDesk's own Bluetooth bridge.
#[must_use]
pub fn classify_net_bus(iface: &str, sys_net: &Path, is_wifi: bool) -> Option<ShareBus> {
    if iface.is_empty()
        || iface == "lo"
        || iface.starts_with("neodesk-bt")
        || iface.starts_with("docker")
        || iface.starts_with("virbr")
        || iface.starts_with("veth")
        || iface.starts_with("tun")
        || iface.starts_with("tap")
        || iface.starts_with("wg")
    {
        return None;
    }
    let dev_link = sys_net.join(iface).join("device");
    let resolved = std::fs::canonicalize(&dev_link).ok().map(|p| p.to_string_lossy().to_ascii_lowercase());
    let driver = std::fs::canonicalize(dev_link.join("driver"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    if let Some(ref path) = resolved
        && path.contains("t2bce_vhci")
    {
        return None;
    }
    if is_wifi {
        return Some(ShareBus::Wifi);
    }
    if iface.starts_with("thunderbolt")
        || driver.contains("thunderbolt")
        || resolved.as_deref().is_some_and(|p| p.contains("/thunderbolt/") || p.contains("/domain"))
    {
        return Some(ShareBus::Thunderbolt);
    }
    if iface.starts_with("usb")
        || matches!(driver.as_str(), "cdc_ncm" | "cdc_ether" | "rndis_host" | "r8152" | "asix" | "ax88179_178a")
        || resolved.as_deref().is_some_and(|p| p.contains("/usb"))
    {
        return Some(ShareBus::Usb);
    }
    Some(ShareBus::Ethernet)
}

/// Resolve the enforced `firewalld` zone name for a sharing access level, falling back cleanly if the
/// custom NeoDesk zone files are not yet installed on the host.
#[must_use]
pub fn share_zone_for_access(access_level: &str, zones_dir: &Path) -> &'static str {
    let has = |name: &str| {
        zones_dir.join(format!("{name}.xml")).is_file()
            || Path::new("/etc/firewalld/zones").join(format!("{name}.xml")).is_file()
    };
    match access_level {
        "trusted" => "trusted",
        "lan" => {
            if has(ZONE_SHARED_LAN) {
                ZONE_SHARED_LAN
            } else {
                "home"
            }
        }
        _ => {
            if has(ZONE_SHARED_ISOLATED) {
                ZONE_SHARED_ISOLATED
            } else {
                "nm-shared"
            }
        }
    }
}

/// Human-readable description of a shared connection's firewall privacy/access level.
#[must_use]
pub fn share_zone_label(zone: &str) -> &'static str {
    match zone {
        ZONE_SHARED_LAN | "home" => "Internet + Local Devices (Home)",
        "trusted" => "Full Access (Trusted)",
        _ => "Internet only (Isolated)",
    }
}

fn parse_share_target(target: &str) -> Res<(ShareBus, String)> {
    let Some((prefix, iface)) = target.trim().split_once(':') else {
        return Err(SettingError::new("choose an adapter to share Internet over first"));
    };
    let iface = clean_vpn_field("Adapter", iface)?;
    if iface.is_empty() {
        return Err(SettingError::new("choose an adapter to share Internet over first"));
    }
    let bus = match prefix {
        "wifi" => ShareBus::Wifi,
        "thunderbolt" => ShareBus::Thunderbolt,
        "usb" => ShareBus::Usb,
        "ethernet" => ShareBus::Ethernet,
        "bluetooth" => ShareBus::Bluetooth,
        _ => return Err(SettingError::new("unsupported sharing adapter type")),
    };
    Ok((bus, iface))
}

/// Build the `nmcli connection add` arguments for Internet Connection Sharing across Wi-Fi,
/// Thunderbolt PC-to-PC, USB / USB-C, wired Ethernet, and Bluetooth PAN bridge targets.
///
/// Returns `(connection_name, nmcli_add_args, optional_wifi_passphrase)`.
///
/// # Errors
/// Target, SSID, passphrase, or custom subnet failed validation.
#[allow(clippy::too_many_lines)] // clear per-bus sharing parameter builder
pub fn build_share_nmcli_args(spec: &ShareSpec, host: &str, zone: &str) -> Res<(String, Vec<String>, Option<String>)> {
    let (bus, iface) = parse_share_target(&spec.target)?;
    let custom_name = clean_vpn_field("Share name", &spec.name)?;
    let subnet = clean_vpn_field("Custom subnet", &spec.subnet)?;
    if !subnet.is_empty() && !subnet.contains('/') {
        return Err(SettingError::new("custom subnet must include a prefix (e.g. 10.42.5.1/24)"));
    }

    match bus {
        ShareBus::Wifi => {
            let ssid = if custom_name.is_empty() {
                format!("NeoDesk-{host}").chars().take(MAX_SSID_BYTES).collect()
            } else {
                if custom_name.len() > MAX_SSID_BYTES {
                    return Err(SettingError(format!("Wi-Fi network name must be at most {MAX_SSID_BYTES} bytes")));
                }
                custom_name
            };
            let con_name = format!("NeoDesk Share ({iface})");
            let security = if spec.security.is_empty() { "wpa2" } else { spec.security.as_str() };
            let mut args = vec![
                "connection".to_owned(),
                "add".to_owned(),
                "type".to_owned(),
                "wifi".to_owned(),
                "ifname".to_owned(),
                iface,
                "con-name".to_owned(),
                con_name.clone(),
                "autoconnect".to_owned(),
                "no".to_owned(),
                "ssid".to_owned(),
                ssid,
                "--".to_owned(),
                "802-11-wireless.mode".to_owned(),
                "ap".to_owned(),
                "ipv4.method".to_owned(),
                "shared".to_owned(),
                "ipv6.method".to_owned(),
                "ignore".to_owned(),
                "connection.zone".to_owned(),
                zone.to_owned(),
            ];
            if !subnet.is_empty() {
                args.push("ipv4.addresses".to_owned());
                args.push(subnet);
            }
            if matches!(spec.band.as_str(), "a" | "bg") {
                args.push("802-11-wireless.band".to_owned());
                args.push(spec.band.clone());
            }
            if spec.hidden_ssid {
                args.push("802-11-wireless.hidden".to_owned());
                args.push("yes".to_owned());
            }
            if spec.ap_isolation {
                args.push("802-11-wireless.ap-isolation".to_owned());
                args.push("1".to_owned());
            }
            let used_passphrase = match security {
                "open" => None,
                "wpa3" | "wpa2" => {
                    let raw_pw = clean_vpn_field("Passphrase", &spec.passphrase)?;
                    let pw = if raw_pw.is_empty() { nm::default_hotspot_passphrase() } else { raw_pw };
                    let chars = pw.chars().count();
                    if !(MIN_PSK..=MAX_PSK).contains(&chars) {
                        return Err(SettingError(format!(
                            "Wi-Fi passphrase must be {MIN_PSK} to {MAX_PSK} characters"
                        )));
                    }
                    if security == "wpa3" {
                        args.extend([
                            "wifi-sec.key-mgmt".to_owned(),
                            "sae".to_owned(),
                            "wifi-sec.psk".to_owned(),
                            pw.clone(),
                        ]);
                    } else {
                        args.extend([
                            "wifi-sec.key-mgmt".to_owned(),
                            "wpa-psk".to_owned(),
                            "wifi-sec.proto".to_owned(),
                            "rsn".to_owned(),
                            "wifi-sec.pairwise".to_owned(),
                            "ccmp".to_owned(),
                            "wifi-sec.group".to_owned(),
                            "ccmp".to_owned(),
                            "wifi-sec.psk".to_owned(),
                            pw.clone(),
                        ]);
                    }
                    Some(pw)
                }
                _ => return Err(SettingError::new("unsupported Wi-Fi security mode")),
            };
            Ok((con_name, args, used_passphrase))
        }
        ShareBus::Thunderbolt | ShareBus::Usb | ShareBus::Ethernet => {
            let con_name =
                if custom_name.is_empty() { format!("NeoDesk Share ({} {iface})", bus.label()) } else { custom_name };
            let mut args = vec![
                "connection".to_owned(),
                "add".to_owned(),
                "type".to_owned(),
                "ethernet".to_owned(),
                "ifname".to_owned(),
                iface,
                "con-name".to_owned(),
                con_name.clone(),
                "autoconnect".to_owned(),
                "no".to_owned(),
                "--".to_owned(),
                "ipv4.method".to_owned(),
                "shared".to_owned(),
                "ipv6.method".to_owned(),
                "ignore".to_owned(),
                "connection.zone".to_owned(),
                zone.to_owned(),
            ];
            if !subnet.is_empty() {
                args.push("ipv4.addresses".to_owned());
                args.push(subnet);
            }
            Ok((con_name, args, None))
        }
        ShareBus::Bluetooth => {
            let con_name =
                if custom_name.is_empty() { format!("NeoDesk Share (Bluetooth {iface})") } else { custom_name };
            let mut args = vec![
                "connection".to_owned(),
                "add".to_owned(),
                "type".to_owned(),
                "bridge".to_owned(),
                "ifname".to_owned(),
                BLUETOOTH_SHARE_BRIDGE.to_owned(),
                "con-name".to_owned(),
                con_name.clone(),
                "autoconnect".to_owned(),
                "no".to_owned(),
                "--".to_owned(),
                "bridge.stp".to_owned(),
                "no".to_owned(),
                "ipv4.method".to_owned(),
                "shared".to_owned(),
                "ipv6.method".to_owned(),
                "ignore".to_owned(),
                "connection.zone".to_owned(),
                zone.to_owned(),
            ];
            if !subnet.is_empty() {
                args.push("ipv4.addresses".to_owned());
                args.push(subnet);
            }
            Ok((con_name, args, None))
        }
    }
}

/// Discover local Bluetooth adapters exposing `org.bluez.NetworkServer1` on the system bus.
fn discover_bluetooth_share_adapters(system: &gio::DBusConnection) -> Vec<String> {
    let Ok(reply_ty) = glib::VariantTy::new("(a{oa{sa{sv}}})") else {
        return Vec::new();
    };
    let Ok(reply) = system.call_sync(
        Some("org.bluez"),
        "/",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
        Some(reply_ty),
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    ) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let objects = reply.child_value(0);
    for entry in objects.iter() {
        let path_val = entry.child_value(0);
        let Some(path) = path_val.str() else { continue };
        let Some(name) = path.strip_prefix("/org/bluez/") else { continue };
        if name.contains('/') || name.is_empty() {
            continue;
        }
        let ifaces = entry.child_value(1);
        for iface in ifaces.iter() {
            if iface.child_value(0).str() == Some("org.bluez.NetworkServer1") {
                found.push(name.to_owned());
                break;
            }
        }
    }
    found.sort();
    found
}

fn bluez_nap_register(system: &gio::DBusConnection, adapter: &str, bridge: &str) -> Res<()> {
    let path = format!("/org/bluez/{adapter}");
    let _ = system.call_sync(
        Some("org.bluez"),
        &path,
        "org.bluez.NetworkServer1",
        "Unregister",
        Some(&("nap",).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    );
    system
        .call_sync(
            Some("org.bluez"),
            &path,
            "org.bluez.NetworkServer1",
            "Register",
            Some(&("nap", bridge).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            3_000,
            gio::Cancellable::NONE,
        )
        .map(|_| ())
        .map_err(|err| SettingError(format!("BlueZ Bluetooth tethering failed: {}", tools::message(&err))))
}

fn bluez_nap_unregister(system: &gio::DBusConnection, adapter: &str) {
    let path = format!("/org/bluez/{adapter}");
    let _ = system.call_sync(
        Some("org.bluez"),
        &path,
        "org.bluez.NetworkServer1",
        "Unregister",
        Some(&("nap",).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    );
}

/// Start Internet Connection Sharing via `nmcli` (injectable tool path for unit tests).
///
/// # Errors
/// Validation failed, `nmcli` missing, or NetworkManager refused.
pub fn start_sharing_with(
    spec: &ShareSpec,
    host: &str,
    zones_dir: &Path,
    nmcli: &str,
    timeout: Duration,
) -> Res<(String, Option<String>)> {
    let strip = neodesk_core::pyrepr::strip;
    let Some(nmcli_bin) = tools::which(nmcli) else {
        return Err(SettingError::new("nmcli is not installed"));
    };
    let zone = share_zone_for_access(&spec.access_level, zones_dir);
    let (con_name, add_args, passphrase) = build_share_nmcli_args(spec, host, zone)?;
    let failed = |reason: &str| SettingError(format!("Internet sharing could not start: {reason}"));

    let _ = run_for(&nmcli_bin, &["connection", "delete", con_name.as_str()], timeout);

    let add_refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
    match run_for(&nmcli_bin, &add_refs, timeout) {
        Err(err) => return Err(failed(&err.to_string())),
        Ok(None) => return Err(failed("nmcli did not answer")),
        Ok(Some((false, out, err))) => {
            return Err(failed(if strip(&err).is_empty() { strip(&out) } else { strip(&err) }));
        }
        Ok(Some((true, _, _))) => {}
    }
    match run_for(&nmcli_bin, &["connection", "up", con_name.as_str()], timeout) {
        Err(err) => Err(failed(&err.to_string())),
        Ok(None) => Err(failed("nmcli did not answer while activating the shared interface")),
        Ok(Some((false, out, err))) => Err(failed(if strip(&err).is_empty() { strip(&out) } else { strip(&err) })),
        Ok(Some((true, _, _))) => Ok((con_name, passphrase)),
    }
}

impl NetworkService for Network {
    fn wifi_enabled(&self) -> bool {
        self.nm.manager_flag("WirelessEnabled")
    }

    fn set_wifi_enabled(&self, enabled: bool) -> Res<()> {
        let (name, path) = NM_PROPERTIES_TARGET;
        let args = (nm::NM, "WirelessEnabled", enabled.to_variant()).to_variant();
        self.system
            .call_sync(
                Some(name),
                path,
                dbus::PROPERTIES,
                "Set",
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                DEFAULT_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .map(|_| ())
            .map_err(|err| SettingError(format!("NetworkManager refused: {}", tools::message(&err))))
    }

    fn networks(&self) -> Vec<WifiNetwork> {
        let saved: Vec<String> = self.nm.connections().iter().filter(|c| c.has_wireless()).map(profile_ssid).collect();
        let adapters: Vec<(Option<String>, Vec<nm::AccessPoint>)> =
            self.wifi_devices().iter().map(|d| (d.active_access_point.clone(), self.points(d))).collect();
        networks_from(&adapters, &saved)
    }

    fn wired(&self) -> Vec<(String, String)> {
        self.nm
            .devices()
            .into_iter()
            .filter(|d| d.device_type == nm::DEVICE_TYPE_ETHERNET || d.device_type == DEVICE_TYPE_VETH)
            .map(|d| (d.interface, state_text(d.state)))
            .collect()
    }

    fn vpns(&self) -> Vec<Profile> {
        profiles_of(&self.nm, Some(&VPN_TYPES))
    }

    fn portal(&self) -> bool {
        self.nm.connectivity() == nm::CONNECTIVITY_PORTAL
    }

    fn profiles(&self) -> Vec<Profile> {
        profiles_of(&self.nm, None)
    }

    fn details(&self, uuid: &str) -> Res<Details> {
        Ok(details_of(&self.connection(uuid)?.settings))
    }

    fn set_ip(&self, uuid: &str, family: u8, method: &str, manual: Option<ManualIp>) -> Res<()> {
        self.save(uuid, Edit::Ip(family, method.to_owned(), manual))
    }

    fn set_autoconnect(&self, uuid: &str, enabled: bool) -> Res<()> {
        self.save(uuid, Edit::Autoconnect(enabled))
    }

    fn set_metered(&self, uuid: &str, value: &str) -> Res<()> {
        self.save(uuid, Edit::Metered(value.to_owned()))
    }

    fn set_mac_policy(&self, uuid: &str, policy: &str) -> Res<()> {
        self.save(uuid, Edit::MacPolicy(policy.to_owned()))
    }

    fn set_proxy(&self, uuid: &str, pac_url: &str) -> Res<()> {
        self.save(uuid, Edit::Proxy(pac_url.to_owned()))
    }

    fn import_vpn(&self, path: &str) -> Res<String> {
        import_vpn(path, &self.home)
    }

    fn create_vpn(&self, spec: &VpnSetupSpec) -> Res<String> {
        create_vpn(spec, &self.home)
    }

    fn delete_connection(&self, uuid: &str) -> Res<String> {
        let profile = self.connection(uuid)?;
        let name = profile.id();
        let nm = Rc::clone(&self.nm);
        self.spawn_change(Change::Forget, async move { nm.delete(&profile.path).await });
        Ok(format!("Removing {name}…"))
    }

    fn generate_wireguard_keypair(&self) -> Res<(String, String)> {
        generate_wireguard_keypair()
    }

    fn connect_wifi(&self, ssid: &str, password: &str, hidden: bool) -> Res<String> {
        let devices = self.wifi_devices();
        let adapter = devices.first().map(|d| (d.path.clone(), self.points(d)));
        let connections = self.nm.connections();
        let (device, join) = plan_join(ssid, password, hidden, adapter.as_ref(), &connections)?;
        match join {
            Join::Activate { profile, point } => self.activate(profile, Some(device), point),
            Join::Add { settings, point } => {
                Self::add_and_activate(Rc::clone(&self.nm), &self.on_done, settings, device, point);
            }
            Join::Replace { profile, settings, point } => {
                let (nm, on_done, ssid) = (Rc::clone(&self.nm), Rc::clone(&self.on_done), ssid.to_owned());
                dbus::spawn(async move {
                    // a new password for a saved network replaces it; keep the saved one rather than add a second
                    if let Err(err) = nm.delete(&profile).await {
                        on_done(&format!("Could not replace the saved {ssid}: {}", err.plain()));
                        return;
                    }
                    Self::add_and_activate(nm, &on_done, settings, device, point);
                });
            }
        }
        Ok(format!("Connecting to {ssid}…"))
    }

    fn connect_enterprise_wifi(
        &self,
        ssid: &str,
        identity: &str,
        password: &str,
        eap: &str,
        phase2_auth: &str,
        hidden: bool,
    ) -> Res<String> {
        let settings = new_enterprise_wifi(ssid, identity, password, eap, phase2_auth, hidden)?;
        let devices = self.wifi_devices();
        let Some(adapter) = devices.first() else {
            return Err(SettingError::new("there is no Wi-Fi adapter"));
        };
        let point = strongest(&self.points(adapter), ssid);
        let existing = self.nm.connections().into_iter().find(|c| profile_ssid(c) == ssid);
        let device = adapter.path.clone();
        if let Some(saved) = existing {
            let (nm, on_done, ssid_owned) = (Rc::clone(&self.nm), Rc::clone(&self.on_done), ssid.to_owned());
            dbus::spawn(async move {
                if let Err(err) = nm.delete(&saved.path).await {
                    on_done(&format!("Could not replace the saved {ssid_owned}: {}", err.plain()));
                    return;
                }
                Self::add_and_activate(nm, &on_done, settings, device, point);
            });
        } else {
            Self::add_and_activate(Rc::clone(&self.nm), &self.on_done, settings, device, point);
        }
        Ok(format!("Connecting to {ssid}…"))
    }

    fn forget(&self, ssid: &str) -> Res<String> {
        let matching: Vec<nm::Profile> =
            self.nm.connections().into_iter().filter(|c| profile_ssid(c) == ssid).collect();
        if matching.is_empty() {
            return Err(SettingError(format!("{ssid} is not saved")));
        }
        for profile in matching {
            let nm = Rc::clone(&self.nm);
            self.spawn_change(Change::Forget, async move { nm.delete(&profile.path).await });
        }
        Ok(format!("Forgetting {ssid}…"))
    }

    fn toggle(&self, uuid: &str) -> Res<String> {
        let profile = self.connection(uuid)?;
        let name = profile.id();
        if let Some(active) = self.nm.active_connections().into_iter().find(|a| a.uuid == uuid) {
            let nm = Rc::clone(&self.nm);
            self.spawn_change(Change::Disconnect, async move { nm.deactivate(&active.path).await });
            return Ok(format!("Disconnecting {name}…"));
        }
        self.activate(profile.path, None, None);
        Ok(format!("Connecting {name}…"))
    }

    fn wifi_adapters(&self) -> Vec<WifiAdapterInfo> {
        let sys_net = Path::new(nm::SYS_NET);
        self.nm
            .wifi_adapters()
            .into_iter()
            .map(|dev| WifiAdapterInfo {
                supports_monitor: nm::wifi_supports_monitor(sys_net, &dev.interface),
                monitor_active: nm::wifi_is_monitor(sys_net, &dev.interface),
                interface: dev.interface,
            })
            .collect()
    }

    fn set_monitor_mode(&self, iface: &str, enable: bool) -> Res<String> {
        let mode = if enable { "on" } else { "off" };
        tools::ask_helper(&tools::helper(), &["wifi-monitor", iface, mode], "switch Wi-Fi monitor mode")?;
        Ok(format!("Monitor mode {} on {iface}", if enable { "enabled" } else { "disabled" }))
    }

    fn connection_password(&self, uuid: &str) -> Res<Option<String>> {
        let profile = self.connection(uuid)?;
        let reply = self
            .system
            .call_sync(
                Some(nm::NM),
                &profile.path,
                nm::CONNECTION,
                "GetSecrets",
                Some(&("802-11-wireless-security",).to_variant()),
                Some(glib::VariantTy::new("(a{sa{sv}})").map_err(|e| SettingError(e.to_string()))?),
                gio::DBusCallFlags::NONE,
                DEFAULT_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .map_err(|err| SettingError(format!("could not read password: {}", err.message())))?;
        let settings = reply.child_value(0);
        for entry in settings.iter() {
            let section_val = entry.child_value(0);
            if section_val.str() != Some(SECURITY) {
                continue;
            }
            for item in entry.child_value(1).iter() {
                let key_val = item.child_value(0);
                let Some(key) = key_val.str() else { continue };
                if matches!(key, "psk" | "wep-key0" | "password")
                    && let Some(val) = item.child_value(1).as_variant()
                    && let Some(secret) = val.str()
                    && !secret.is_empty()
                {
                    return Ok(Some(secret.to_owned()));
                }
            }
        }
        Ok(None)
    }

    fn set_zone(&self, uuid: &str, zone: &str) -> Res<()> {
        self.save(uuid, Edit::Zone(zone.to_owned()))
    }

    fn active_summary(&self) -> Option<ActiveNetworkSummary> {
        let actives = self.nm.active_connections();
        let non_loopback: Vec<_> = actives
            .into_iter()
            .filter(|a| !self.nm.connection(&a.connection).is_some_and(|p| p.is_type("loopback")))
            .collect();
        let chosen = non_loopback
            .iter()
            .find(|a| self.nm.connection(&a.connection).is_some_and(|p| p.is_type(WIRELESS)))
            .or_else(|| non_loopback.first())?;
        let live = self.nm.live_info(chosen);
        let is_wifi = live.kind == WIRELESS;
        let name = if live.ssid.is_empty() { live.name.clone() } else { live.ssid.clone() };
        let mut parts = vec![name.clone()];
        if !live.interface.is_empty() {
            parts.push(live.interface.clone());
        }
        if is_wifi {
            let band = if live.frequency_mhz == 0 {
                ""
            } else if live.frequency_mhz < 3000 {
                "2.4 GHz"
            } else if live.frequency_mhz < 5925 {
                "5 GHz"
            } else {
                "6 GHz"
            };
            if !band.is_empty() {
                if live.channel > 0 {
                    parts.push(format!("{band} (Ch {})", live.channel));
                } else {
                    parts.push(band.to_owned());
                }
            }
            if live.strength > 0 {
                parts.push(format!("{}%", live.strength));
            }
        }
        if let Some(mbps) = live.speed_mbps {
            parts.push(format!("{mbps} Mbps"));
        }
        let mut addr_parts = Vec::new();
        if !live.ipv4_addresses.is_empty() {
            addr_parts.push(live.ipv4_addresses.join(", "));
        }
        if !live.ipv4_gateway.is_empty() {
            addr_parts.push(format!("Gateway {}", live.ipv4_gateway));
        }
        if !live.ipv4_dns.is_empty() {
            addr_parts.push(format!("DNS {}", live.ipv4_dns.join(", ")));
        }
        let addressing_line =
            if addr_parts.is_empty() { "No IP address assigned".to_owned() } else { addr_parts.join(" \u{00b7} ") };
        let zone =
            if nm::is_private_zone(&live.zone) { nm::ZONE_PRIVATE.to_owned() } else { nm::ZONE_PUBLIC.to_owned() };
        Some(ActiveNetworkSummary {
            name,
            uuid: live.uuid,
            interface: live.interface,
            zone,
            summary_line: parts.join(" \u{00b7} "),
            addressing_line,
            is_wifi,
        })
    }

    fn start_speed_test(&self, on_update: Rc<dyn Fn(String)>) -> Res<String> {
        enum Msg {
            Text(String),
            Done(String),
        }
        let (tx, rx) = mpsc::channel::<Msg>();
        let cancel = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            let ptx = tx.clone();
            let res = neodesk_services::speedtest::run_speed_test(&cancel, move |p| {
                let _ = ptx.send(Msg::Text(p.label));
            });
            let final_msg = match res {
                Ok(r) => format!("{} ({})", neodesk_services::speedtest::format_summary(&r), r.server),
                Err(e) => format!("Speed test failed: {e}"),
            };
            let _ = tx.send(Msg::Done(final_msg));
        });
        let on_done = Rc::clone(&self.on_done);
        glib::timeout_add_local(Duration::from_millis(80), move || {
            loop {
                match rx.try_recv() {
                    Ok(Msg::Text(text)) => {
                        on_update(text);
                        on_done("");
                    }
                    Ok(Msg::Done(text)) => {
                        on_update(text.clone());
                        on_done(&text);
                        return glib::ControlFlow::Break;
                    }
                    Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                }
            }
        });
        Ok("Running Internet speed test…".to_owned())
    }

    fn active_hotspot_name(&self) -> Option<String> {
        let active = self.nm.active_hotspot()?;
        let ssid = self
            .nm
            .connection(&active.connection)
            .and_then(|p| p.wireless_ssid())
            .map_or_else(|| active.id.clone(), |s| nm::ssid_to_utf8(&s));
        Some(ssid)
    }

    fn toggle_hotspot(&self) -> Res<String> {
        if let Some(active) = self.nm.active_hotspot() {
            let nm_client = Rc::clone(&self.nm);
            let on_done = Rc::clone(&self.on_done);
            let path = active.path;
            dbus::spawn(async move {
                match nm_client.deactivate(&path).await {
                    Ok(()) => on_done("Wi-Fi Hotspot stopped"),
                    Err(err) => on_done(&format!("Could not stop Wi-Fi Hotspot: {}", err.message)),
                }
            });
            return Ok("Stopping Wi-Fi Hotspot…".to_owned());
        }
        let Some(dev) = self.nm.preferred_wifi_adapter("") else {
            return Err(SettingError::new("no Wi-Fi adapter found for hotspot"));
        };
        let host = std::fs::read_to_string("/etc/hostname")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "NeoDesk".to_owned());
        let ssid: String = format!("NeoDesk-{host}").chars().take(32).collect();
        let password = nm::default_hotspot_passphrase();
        let nm_client = Rc::clone(&self.nm);
        let on_done = Rc::clone(&self.on_done);
        let ssid_move = ssid.clone();
        let pw_move = password.clone();
        dbus::spawn(async move {
            match nm_client.start_hotspot(&ssid_move, &pw_move, &dev.path, Some(&dev.interface)).await {
                Ok(_) => on_done(&format!(
                    "Wi-Fi Hotspot '{ssid_move}' active (password: {pw_move} — open the bar Wi-Fi menu for a scannable QR code)"
                )),
                Err(err) => on_done(&format!("Could not start Wi-Fi Hotspot: {}", err.message)),
            }
        });
        Ok(format!("Starting Wi-Fi Hotspot '{ssid}' (password: {password})…"))
    }

    fn share_adapters(&self) -> Vec<ShareAdapter> {
        let sys_net = Path::new(nm::SYS_NET);
        let mut found = Vec::new();
        for dev in self.nm.devices() {
            let is_wifi = dev.device_type == nm::DEVICE_TYPE_WIFI;
            let is_eth = dev.device_type == nm::DEVICE_TYPE_ETHERNET || dev.device_type == DEVICE_TYPE_VETH;
            if !is_wifi && !is_eth {
                continue;
            }
            let Some(bus) = classify_net_bus(&dev.interface, sys_net, is_wifi) else {
                continue;
            };
            let key = format!("{}:{}", bus.prefix(), dev.interface);
            let label = format!("{} — {}", bus.label(), dev.interface);
            found.push(ShareAdapter { key, interface: dev.interface, bus, label });
        }
        for hci in discover_bluetooth_share_adapters(&self.system) {
            found.push(ShareAdapter {
                key: format!("bluetooth:{hci}"),
                interface: hci.clone(),
                bus: ShareBus::Bluetooth,
                label: format!("{} — {hci}", ShareBus::Bluetooth.label()),
            });
        }
        found.sort_by(|a, b| a.label.cmp(&b.label));
        found
    }

    fn active_shares(&self) -> Vec<ActiveShare> {
        let sys_net = Path::new(nm::SYS_NET);
        let mut found = Vec::new();
        for active in self.nm.active_connections() {
            let Some(profile) = self.nm.connection(&active.connection) else { continue };
            let method = text_of(profile.settings.get("ipv4"), "method").unwrap_or_default();
            if method != "shared" {
                continue;
            }
            let conn_type = text_of(profile.settings.get("connection"), "type").unwrap_or_default();
            let iface = text_of(profile.settings.get("connection"), "interface-name").unwrap_or_default();
            let zone = text_of(profile.settings.get("connection"), "zone").unwrap_or_default();
            let zone_lbl = share_zone_label(&zone);
            let (bus_lbl, bt_adapter) = if iface == BLUETOOTH_SHARE_BRIDGE || conn_type == "bridge" {
                let hci = discover_bluetooth_share_adapters(&self.system).into_iter().next();
                (ShareBus::Bluetooth.label(), hci)
            } else if conn_type == WIRELESS {
                (ShareBus::Wifi.label(), None)
            } else {
                let bus = classify_net_bus(&iface, sys_net, false).unwrap_or(ShareBus::Ethernet);
                (bus.label(), None)
            };
            let display_name = if conn_type == WIRELESS {
                profile.wireless_ssid().map_or_else(|| active.id.clone(), |s| nm::ssid_to_utf8(&s))
            } else {
                active.id.clone()
            };
            let summary = if iface.is_empty() {
                format!("{bus_lbl} · {zone_lbl}")
            } else {
                format!("{bus_lbl} ({iface}) · {zone_lbl}")
            };
            found.push(ActiveShare {
                uuid: active.uuid,
                name: display_name,
                interface: iface,
                summary,
                bluetooth_adapter: bt_adapter,
            });
        }
        found
    }

    fn start_sharing(&self, spec: &ShareSpec) -> Res<String> {
        let (bus, iface) = parse_share_target(&spec.target)?;
        let host = std::fs::read_to_string("/etc/hostname")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "NeoDesk".to_owned());
        let zones_dir = Path::new("/usr/lib/firewalld/zones");
        let (con_name, passphrase) = start_sharing_with(spec, &host, zones_dir, "nmcli", IMPORT_TIMEOUT)?;
        let access_lbl = share_zone_label(share_zone_for_access(&spec.access_level, zones_dir));
        if bus == ShareBus::Bluetooth {
            if let Err(err) = bluez_nap_register(&self.system, &iface, BLUETOOTH_SHARE_BRIDGE) {
                if let Some(nmcli) = tools::which("nmcli") {
                    let _ = run_for(&nmcli, &["connection", "down", con_name.as_str()], IMPORT_TIMEOUT);
                }
                return Err(err);
            }
            return Ok(format!(
                "Bluetooth Internet sharing active on {iface} ({access_lbl}) — paired devices can now connect"
            ));
        }
        if let Some(pw) = passphrase {
            Ok(format!("Sharing Internet over {} ({iface}) — {access_lbl} · passphrase: {pw}", bus.label()))
        } else {
            Ok(format!("Sharing Internet over {} ({iface}) — {access_lbl}", bus.label()))
        }
    }

    fn stop_sharing(&self, share: &ActiveShare) -> Res<String> {
        if let Some(ref hci) = share.bluetooth_adapter {
            bluez_nap_unregister(&self.system, hci);
        }
        if let Some(active) = self.nm.active_connections().into_iter().find(|a| a.uuid == share.uuid) {
            let nm_client = Rc::clone(&self.nm);
            let on_done = Rc::clone(&self.on_done);
            let name = share.name.clone();
            let iface = share.interface.clone();
            let path = active.path;
            dbus::spawn(async move {
                match nm_client.deactivate(&path).await {
                    Ok(()) => {
                        if !iface.is_empty() {
                            let _ = tools::ask_helper(
                                &tools::helper(),
                                &["hotspot-limits", &iface, "0", "0"],
                                "clear hotspot bandwidth limits",
                            );
                        }
                        on_done(&format!("Stopped sharing '{name}'"));
                    }
                    Err(err) => on_done(&format!("Could not stop sharing '{name}': {}", err.message)),
                }
            });
            return Ok(format!("Stopping Internet sharing on '{}'…", share.name));
        }
        Ok(format!("Stopped Internet sharing on '{}'", share.name))
    }

    fn hotspot_profiles(&self) -> HotspotProfileStore {
        HotspotProfileStore::load_or_default(&self.hotspot_store_path())
    }

    fn save_hotspot_profile(&self, profile: HotspotProfile) -> Res<String> {
        let path = self.hotspot_store_path();
        let mut store = HotspotProfileStore::load_or_default(&path);
        let name = profile.name.trim().to_owned();
        store.upsert(profile).map_err(SettingError)?;
        store.save(&path).map_err(SettingError)?;
        Ok(format!("Saved hotspot profile '{name}'"))
    }

    fn delete_hotspot_profile(&self, id: &str) -> Res<String> {
        let path = self.hotspot_store_path();
        let mut store = HotspotProfileStore::load_or_default(&path);
        let removed = store.delete(id).map_err(SettingError)?;
        store.save(&path).map_err(SettingError)?;
        Ok(format!("Deleted hotspot profile '{removed}'"))
    }

    fn start_hotspot_profile(&self, profile: &HotspotProfile) -> Res<String> {
        profile.validate().map_err(SettingError)?;
        let sys_net = Path::new(nm::SYS_NET);
        let adapters = self.nm.wifi_adapters();
        let chosen = adapters
            .iter()
            .find(|d| nm::wifi_supports_ap(sys_net, &d.interface))
            .or_else(|| adapters.first())
            .ok_or_else(|| SettingError::new("no AP-capable Wi-Fi adapter found for hotspot"))?;
        let iface = chosen.interface.clone();
        let dev_path = chosen.path.clone();
        let effective_pw = if profile.security == "open" {
            String::new()
        } else if profile.passphrase.is_empty() {
            nm::default_hotspot_passphrase()
        } else {
            profile.passphrase.clone()
        };
        let zone = share_zone_for_access(&profile.access_level, Path::new("/usr/lib/firewalld/zones"));
        let path = self.hotspot_store_path();
        let mut store = HotspotProfileStore::load_or_default(&path);
        let _ = store.upsert(profile.clone());
        let _ = store.save(&path);

        let nm_client = Rc::clone(&self.nm);
        let on_done = Rc::clone(&self.on_done);
        let prof_clone = profile.clone();
        let pw_clone = effective_pw.clone();
        let iface_clone = iface.clone();
        dbus::spawn(async move {
            match nm_client.start_hotspot_profile(&prof_clone, &pw_clone, &dev_path, Some(&iface_clone), zone).await {
                Ok(_) => {
                    let down = prof_clone.download_mbps.to_string();
                    let up = prof_clone.upload_mbps.to_string();
                    let _ = tools::ask_helper(
                        &tools::helper(),
                        &["hotspot-limits", &iface_clone, &down, &up],
                        "apply hotspot bandwidth limits",
                    );
                    let detail = if pw_clone.is_empty() {
                        format!("Open · {}", prof_clone.summary())
                    } else {
                        format!("password: {pw_clone} · {}", prof_clone.summary())
                    };
                    on_done(&format!("{} Hotspot '{}' active ({detail})", prof_clone.name, prof_clone.ssid));
                }
                Err(err) => on_done(&format!("Could not start hotspot '{}': {}", prof_clone.name, err.message)),
            }
        });
        Ok(format!("Starting {} Hotspot '{}' on {iface}…", profile.name, profile.ssid))
    }
}

impl Network {
    fn hotspot_store_path(&self) -> PathBuf {
        let cfg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| self.home.join(".config"));
        cfg.join("neodesk").join(neodesk_core::hotspot::FILE_NAME)
    }
}

/// Saved connections (of `kinds`), by name.
fn profiles_of(nm: &Nm, kinds: Option<&[&str]>) -> Vec<Profile> {
    let active: Vec<String> = nm.active_connections().into_iter().map(|a| a.uuid).collect();
    let mut found: Vec<Profile> = nm
        .connections()
        .iter()
        .filter_map(|c| {
            let kind = text_of(c.settings.get("connection"), "type").unwrap_or_default();
            let service_type = text_of(c.settings.get("vpn"), "service-type");
            let vpn_kind = vpn_protocol_label(&kind, service_type.as_deref());
            kinds.is_none_or(|k| k.contains(&kind.as_str())).then(|| Profile {
                uuid: c.uuid(),
                name: c.id(),
                active: active.contains(&c.uuid()),
                kind,
                vpn_kind,
            })
        })
        .collect();
    found.sort_by_key(|p| p.name.to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn nmcli(folder: &Path, script: &str) -> String {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!("nmcli-{id}"));
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    #[test]
    fn a_vpn_file_is_imported_with_nmcli_and_refusals_say_why() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("office.ovpn"), "client\n").unwrap();
        std::fs::write(home.path().join("Work.CONF"), "[Interface]\n").unwrap();
        std::fs::write(home.path().join("notes.txt"), "not a VPN").unwrap();
        let args = home.path().join("args");
        let record = nmcli(home.path(), &format!("printf '%s\\n' \"$@\" > '{}'", args.display()));
        let import = |typed: &str, tool: &str| import_vpn_with(typed, home.path(), tool, IMPORT_TIMEOUT);
        assert_eq!(import(" ~/office.ovpn ", &record), Ok("Imported office".to_owned()));
        let expected =
            format!("connection\nimport\ntype\nopenvpn\nfile\n{}\n", home.path().join("office.ovpn").display());
        assert_eq!(std::fs::read_to_string(&args).unwrap(), expected);
        assert_eq!(import("~/Work.CONF", &record), Ok("Imported Work".to_owned()));
        let choose =
            Err(SettingError::new("choose an existing .ovpn (OpenVPN), .conf (WireGuard), or .pcf (Cisco VPNC) file"));
        assert_eq!(import("~/notes.txt", &record), choose);
        assert_eq!(import("~/missing.ovpn", &record), choose);
        assert!(import("office.ovpn", &record).unwrap_err().0.contains("must be absolute"));
        let missing = home.path().join("none").display().to_string();
        assert_eq!(import("~/office.ovpn", &missing), Err(SettingError::new("nmcli is not installed")));
        let refusing = nmcli(home.path(), "echo out; echo ' bad file ' >&2; exit 1");
        assert_eq!(import("~/office.ovpn", &refusing), Err(SettingError::new("the VPN was not imported: bad file")));
        let quiet = nmcli(home.path(), "echo ' only out '; exit 1");
        assert_eq!(import("~/office.ovpn", &quiet), Err(SettingError::new("the VPN was not imported: only out")));
    }

    #[test]
    fn legacy_ovpn_profiles_are_normalized_for_openvpn_26_and_arch() {
        let legacy = "client\r\ndev tun\r\nuser nobody\r\ngroup nogroup\r\ncipher AES-256-CBC\r\n<ca>\r\ngroup nogroup\r\n</ca>\r\n";
        let (out, changed) = normalize_ovpn_for_modern_openvpn(legacy);
        assert!(changed);
        assert!(out.contains("\ngroup nobody\n"));
        assert!(out.contains("data-ciphers AES-256-GCM:AES-128-GCM:CHACHA20-POLY1305:AES-256-CBC\n"));
        assert!(out.contains("data-ciphers-fallback AES-256-CBC\n"));
        // Directives are inserted before inline PEM blocks, and inline block text is never altered.
        let dc_pos = out.find("data-ciphers ").unwrap();
        let ca_pos = out.find("<ca>").unwrap();
        assert!(dc_pos < ca_pos);
        assert!(out.contains("<ca>\ngroup nogroup\n</ca>\n"));

        // Already-modern profile stays untouched.
        let modern = "client\ngroup nobody\ndata-ciphers AES-256-GCM\ndata-ciphers-fallback AES-256-GCM\n";
        let (_, modern_changed) = normalize_ovpn_for_modern_openvpn(modern);
        assert!(!modern_changed);

        // End-to-end import stages a private 0600 copy with the same filename and cleans it up.
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("home-vpn.ovpn"), "client\ngroup nogroup\ncipher AES-256-CBC\n").unwrap();
        let captured = home.path().join("staged-content");
        let name_file = home.path().join("staged-name");
        let tool = nmcli(
            home.path(),
            &format!("cp \"$6\" '{}'; basename \"$6\" > '{}'", captured.display(), name_file.display()),
        );
        assert_eq!(
            import_vpn_with("~/home-vpn.ovpn", home.path(), &tool, IMPORT_TIMEOUT),
            Ok("Imported home-vpn".to_owned())
        );
        assert_eq!(std::fs::read_to_string(&name_file).unwrap().trim(), "home-vpn.ovpn");
        let imported = std::fs::read_to_string(&captured).unwrap();
        assert!(imported.contains("group nobody"));
        assert!(imported.contains("data-ciphers-fallback AES-256-CBC"));
        // Original user file was never mutated.
        assert!(std::fs::read_to_string(home.path().join("home-vpn.ovpn")).unwrap().contains("group nogroup"));
    }

    #[test]
    #[allow(clippy::too_many_lines)] // comprehensive multi-protocol VPN test matrix
    fn vpn_creation_supports_every_major_protocol_and_validates_inputs() {
        let home = tempfile::tempdir().unwrap();
        let ca = home.path().join("ca.crt");
        std::fs::write(&ca, "-----BEGIN CERTIFICATE-----\n").unwrap();

        // 1. WireGuard conf generation & nmcli import + split-tunnel modify
        let wg_spec = VpnSetupSpec {
            kind: "wireguard".into(),
            name: "Home WG".into(),
            gateway: "vpn.home.test".into(),
            wg_address: "10.99.0.2/24, 1.1.1.1".into(),
            wg_private_key: "PRIVATE_KEY_BASE64".into(),
            wg_server_pubkey: "SERVER_PUB_BASE64".into(),
            psk: "PSK_BASE64".into(),
            wg_allowed_ips: "10.10.11.0/24".into(),
            split_tunnel: true,
            autoconnect: true,
            ..VpnSetupSpec::default()
        };
        let conf = build_wireguard_conf(&wg_spec).unwrap();
        assert!(conf.contains("PrivateKey = PRIVATE_KEY_BASE64"));
        assert!(conf.contains("Address = 10.99.0.2/24"));
        assert!(conf.contains("DNS = 1.1.1.1"));
        assert!(conf.contains("Endpoint = vpn.home.test:51820"));
        assert!(conf.contains("AllowedIPs = 10.10.11.0/24"));
        assert!(conf.contains("PresharedKey = PSK_BASE64"));
        let log_file = home.path().join("nmcli-wg.log");
        let tool = nmcli(home.path(), &format!("printf '%s\\n' \"$*\" >> '{}'", log_file.display()));
        assert_eq!(
            create_vpn_with(&wg_spec, home.path(), &tool, IMPORT_TIMEOUT),
            Ok("Created WireGuard VPN 'Home WG'".to_owned())
        );
        let wg_log = std::fs::read_to_string(&log_file).unwrap();
        assert!(wg_log.contains("connection import type wireguard file "));
        assert!(wg_log.contains("connection.id Home WG connection.autoconnect yes ipv4.never-default yes"));

        // 2. OpenVPN (password + CA + TCP 443 + split tunnel)
        let ovpn_args = build_nmcli_vpn_args(
            &VpnSetupSpec {
                kind: "openvpn".into(),
                name: "Work OpenVPN".into(),
                gateway: "vpn.work.test".into(),
                username: "alice".into(),
                password: "secret".into(),
                group: "tcp-443".into(),
                ca_cert: "~/ca.crt".into(),
                split_tunnel: true,
                ..VpnSetupSpec::default()
            },
            home.path(),
        )
        .unwrap();
        assert!(ovpn_args.contains(&"openvpn".to_owned()));
        assert!(ovpn_args.iter().any(|a| a.contains("port=443") && a.contains("proto-tcp=yes")));
        assert!(ovpn_args.iter().any(|a| a.contains("password=secret")));

        // 3. IKEv2 / strongSwan (EAP)
        let ikev2_args = build_nmcli_vpn_args(
            &VpnSetupSpec {
                kind: "ikev2".into(),
                name: "Office IKEv2".into(),
                gateway: "ike.work.test".into(),
                username: "alice".into(),
                password: "pw".into(),
                ..VpnSetupSpec::default()
            },
            home.path(),
        )
        .unwrap();
        assert!(ikev2_args.contains(&"strongswan".to_owned()));
        assert!(ikev2_args.iter().any(|a| a.contains("method=eap") && a.contains("address=ike.work.test")));

        // 4. L2TP / IPsec
        let l2tp_args = build_nmcli_vpn_args(
            &VpnSetupSpec {
                kind: "l2tp".into(),
                name: "Corp L2TP".into(),
                gateway: "l2tp.work.test".into(),
                username: "alice".into(),
                password: "pw".into(),
                psk: "shared-secret".into(),
                ..VpnSetupSpec::default()
            },
            home.path(),
        )
        .unwrap();
        assert!(l2tp_args.contains(&"l2tp".to_owned()));
        assert!(l2tp_args.iter().any(|a| a.contains("ipsec-enabled=yes") && a.contains("ipsec-psk=shared-secret")));

        // 5. OpenConnect (GlobalProtect / AnyConnect / Pulse / Fortinet)
        for (kind, proto) in [
            ("openconnect-anyconnect", "protocol=anyconnect"),
            ("openconnect-gp", "protocol=gp"),
            ("openconnect-pulse", "protocol=pulse"),
            ("openconnect-fortinet", "protocol=fortinet"),
        ] {
            let oc_args = build_nmcli_vpn_args(
                &VpnSetupSpec {
                    kind: kind.into(),
                    name: "Corp SSO".into(),
                    gateway: "portal.corp.test".into(),
                    ..VpnSetupSpec::default()
                },
                home.path(),
            )
            .unwrap();
            assert!(oc_args.contains(&"openconnect".to_owned()));
            assert!(oc_args.iter().any(|a| a.contains(proto)), "{kind} missing {proto}");
        }

        // 6. Cisco VPNC & PPTP
        let vpnc_args = build_nmcli_vpn_args(
            &VpnSetupSpec {
                kind: "vpnc".into(),
                name: "Legacy Cisco".into(),
                gateway: "cisco.work.test".into(),
                group: "eng-group".into(),
                psk: "grp-secret".into(),
                username: "alice".into(),
                password: "pw".into(),
                ..VpnSetupSpec::default()
            },
            home.path(),
        )
        .unwrap();
        assert!(vpnc_args.contains(&"vpnc".to_owned()));
        assert!(vpnc_args.iter().any(|a| a.contains("IPSec ID=eng-group")));

        let pptp_args = build_nmcli_vpn_args(
            &VpnSetupSpec {
                kind: "pptp".into(),
                name: "Old PPTP".into(),
                gateway: "pptp.work.test".into(),
                username: "alice".into(),
                password: "pw".into(),
                group: "CORP".into(),
                ..VpnSetupSpec::default()
            },
            home.path(),
        )
        .unwrap();
        assert!(pptp_args.contains(&"pptp".to_owned()));
        assert!(pptp_args.iter().any(|a| a.contains("require-mppe=yes") && a.contains("domain=CORP")));

        // 7. Protocol labels & WireGuard keypair helper
        assert_eq!(vpn_protocol_label("wireguard", None), "WireGuard");
        assert_eq!(vpn_protocol_label("vpn", Some("org.freedesktop.NetworkManager.strongswan")), "IKEv2 / IPsec");
        assert_eq!(vpn_protocol_label("vpn", Some("org.freedesktop.NetworkManager.openconnect")), "OpenConnect");
        let fake_wg = home.path().join("wg");
        std::fs::write(&fake_wg, "#!/bin/sh\nif [ \"$1\" = genkey ]; then echo PRIV123; else echo PUB456; fi\n")
            .unwrap();
        std::fs::set_permissions(&fake_wg, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            generate_wireguard_keypair_with(&fake_wg.display().to_string()),
            Ok(("PRIV123".to_owned(), "PUB456".to_owned()))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // full multi-bus Internet sharing test matrix
    fn internet_sharing_supports_wifi_thunderbolt_usb_ethernet_bluetooth_and_privacy_zones() {
        let dir = tempfile::tempdir().unwrap();
        let zones = dir.path().join("zones");
        std::fs::create_dir_all(&zones).unwrap();
        std::fs::write(zones.join("neodesk-shared-isolated.xml"), "<zone/>").unwrap();
        std::fs::write(zones.join("neodesk-shared-lan.xml"), "<zone/>").unwrap();

        assert_eq!(share_zone_for_access("isolated", &zones), ZONE_SHARED_ISOLATED);
        assert_eq!(share_zone_for_access("lan", &zones), ZONE_SHARED_LAN);
        assert_eq!(share_zone_for_access("trusted", &zones), "trusted");
        assert_eq!(share_zone_for_access("isolated", dir.path()), "nm-shared");

        let sys_net = dir.path().join("net");
        std::fs::create_dir_all(&sys_net).unwrap();
        assert_eq!(classify_net_bus("lo", &sys_net, false), None);
        assert_eq!(classify_net_bus("neodesk-bt0", &sys_net, false), None);
        assert_eq!(classify_net_bus("wlan0", &sys_net, true), Some(ShareBus::Wifi));
        assert_eq!(classify_net_bus("thunderbolt0", &sys_net, false), Some(ShareBus::Thunderbolt));
        assert_eq!(classify_net_bus("usb0", &sys_net, false), Some(ShareBus::Usb));
        assert_eq!(classify_net_bus("enp3s0", &sys_net, false), Some(ShareBus::Ethernet));

        let (con, args, pw) = build_share_nmcli_args(
            &ShareSpec {
                target: "wifi:wlan1".into(),
                name: "PrivateDesk".into(),
                security: "wpa3".into(),
                passphrase: "StrongPassword123!".into(),
                band: "a".into(),
                hidden_ssid: true,
                ap_isolation: true,
                access_level: "isolated".into(),
                subnet: String::new(),
            },
            "neodesk",
            ZONE_SHARED_ISOLATED,
        )
        .unwrap();
        assert_eq!(con, "NeoDesk Share (wlan1)");
        assert_eq!(pw.as_deref(), Some("StrongPassword123!"));
        assert!(args.contains(&"sae".to_owned()));
        assert!(args.contains(&"802-11-wireless.hidden".to_owned()));
        assert!(args.contains(&"802-11-wireless.ap-isolation".to_owned()));
        assert!(args.contains(&ZONE_SHARED_ISOLATED.to_owned()));

        let (tb_con, tb_args, tb_pw) = build_share_nmcli_args(
            &ShareSpec {
                target: "thunderbolt:thunderbolt0".into(),
                access_level: "lan".into(),
                subnet: "10.42.9.1/24".into(),
                ..ShareSpec::default()
            },
            "neodesk",
            ZONE_SHARED_LAN,
        )
        .unwrap();
        assert!(tb_con.contains("Thunderbolt PC-to-PC"));
        assert_eq!(tb_pw, None);
        assert!(tb_args.contains(&"thunderbolt0".to_owned()));
        assert!(tb_args.contains(&"10.42.9.1/24".to_owned()));
        assert!(tb_args.contains(&ZONE_SHARED_LAN.to_owned()));

        let (_, usb_args, _) = build_share_nmcli_args(
            &ShareSpec { target: "usb:enp66s0u2u4".into(), access_level: "isolated".into(), ..ShareSpec::default() },
            "neodesk",
            ZONE_SHARED_ISOLATED,
        )
        .unwrap();
        assert!(usb_args.contains(&"enp66s0u2u4".to_owned()));

        let (_, bt_args, _) = build_share_nmcli_args(
            &ShareSpec { target: "bluetooth:hci0".into(), access_level: "isolated".into(), ..ShareSpec::default() },
            "neodesk",
            ZONE_SHARED_ISOLATED,
        )
        .unwrap();
        assert!(bt_args.contains(&"bridge".to_owned()));
        assert!(bt_args.contains(&BLUETOOTH_SHARE_BRIDGE.to_owned()));

        let log_file = dir.path().join("share-nmcli.log");
        let tool = nmcli(dir.path(), &format!("printf '%s\\n' \"$*\" >> '{}'", log_file.display()));
        let (started, _) = start_sharing_with(
            &ShareSpec {
                target: "thunderbolt:thunderbolt0".into(),
                access_level: "isolated".into(),
                ..ShareSpec::default()
            },
            "neodesk",
            &zones,
            &tool,
            IMPORT_TIMEOUT,
        )
        .unwrap();
        assert!(started.contains("thunderbolt0"));
        let log = std::fs::read_to_string(&log_file).unwrap();
        assert!(log.contains("connection add type ethernet ifname thunderbolt0"));
        assert!(log.contains("connection up "));
    }

    #[test]
    fn a_hung_nmcli_is_reported() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("office.ovpn"), "client\n").unwrap();
        let hung = nmcli(home.path(), "exec /usr/bin/sleep 30");
        let refused = import_vpn_with("~/office.ovpn", home.path(), &hung, Duration::from_millis(200));
        assert_eq!(refused, Err(SettingError::new("the VPN was not imported: nmcli did not answer")));
    }

    #[test]
    fn a_failed_change_says_what_failed_in_the_services_words() {
        let error = CallError {
            name: Some("org.freedesktop.NetworkManager.Failed".into()),
            message: "GDBus.Error:org.freedesktop.NetworkManager.Failed: no: really".into(),
        };
        assert_eq!(Change::Connect.failed(&error), "Connect failed: no: really");
        assert_eq!(Change::Save.failed(&error), "Save failed: no: really");
        assert_eq!(
            [Change::Connect, Change::Disconnect, Change::Forget, Change::Save].map(Change::done),
            ["Connected", "Disconnected", "Forgotten", "Saved"]
        );
    }

    #[test]
    fn a_new_password_for_a_saved_network_replaces_it() {
        let text = "{'connection': {'id': <'Home'>}, '802-11-wireless': {'ssid': <[byte 0x48, 0x6f, 0x6d, 0x65]>}}";
        let variant = glib::Variant::parse(Some(glib::VariantTy::new("a{sa{sv}}").unwrap()), text).unwrap();
        let mut settings = nm::Settings::new();
        for setting in variant.iter() {
            let mut props = dbus::Props::new();
            for entry in setting.child_value(1).iter() {
                let inner = entry.child_value(1).as_variant().unwrap();
                let value = if let Some(id) = inner.str() {
                    text_value(id)
                } else {
                    owned(Variant::from(inner.fixed_array::<u8>().unwrap().to_vec())).unwrap()
                };
                props.insert(entry.child_value(0).str().unwrap().to_owned(), value);
            }
            settings.insert(setting.child_value(0).str().unwrap().to_owned(), props);
        }
        let home = nm::Profile { path: "/saved/1".into(), settings };
        let adapter = ("/wifi".to_owned(), Vec::new());
        let (_, join) = plan_join("Home", "password1", false, Some(&adapter), std::slice::from_ref(&home)).unwrap();
        let Join::Replace { profile, point, .. } = join else { panic!("not replaced: {join:?}") };
        assert_eq!((profile.as_str(), point), ("/saved/1", None));
        let (_, join) = plan_join("Home", "", false, Some(&adapter), std::slice::from_ref(&home)).unwrap();
        assert!(matches!(join, Join::Activate { .. }));
    }

    #[test]
    fn enterprise_wifi_profile_builds_and_validates_802_1x() {
        let settings = new_enterprise_wifi("CorpNet", "alice@corp.example", "s3cr3t", "peap", "mschapv2", false)
            .expect("valid 802.1X settings");
        assert_eq!(text_of(settings.get(SECURITY), "key-mgmt").as_deref(), Some("wpa-eap"));
        assert_eq!(text_of(settings.get("802-1x"), "identity").as_deref(), Some("alice@corp.example"));
        assert_eq!(text_of(settings.get("802-1x"), "phase2-auth").as_deref(), Some("mschapv2"));
        assert_eq!(text_of(settings.get("802-1x"), "password").as_deref(), Some("s3cr3t"));
        assert!(new_enterprise_wifi("CorpNet", "", "s3cr3t", "peap", "mschapv2", false).is_err());
        assert!(new_enterprise_wifi("CorpNet", "alice", "", "peap", "mschapv2", false).is_err());
        assert!(new_enterprise_wifi("CorpNet", "alice", "s3cr3t", "md5", "mschapv2", false).is_err());
    }
}
