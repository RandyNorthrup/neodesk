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
use neodesk_services::dbus::{self, CallError};
use neodesk_services::nm::{self, Nm};
use wait_timeout::ChildExt;
use zbus::zvariant::{OwnedValue, Str, Value};

use super::ipaddr::{self, IPV4, IPV6, Interface, Ip};
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools;

/// The connection types listed as VPNs.
pub const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];
/// The files `nmcli` imports, by suffix.
pub const IMPORT_TYPES: [(&str, &str); 2] = [(".ovpn", "openvpn"), (".conf", "wireguard")];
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
    /// It is in use.
    pub active: bool,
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
    /// Join `ssid` (its saved settings, or `password` for a new network).
    ///
    /// # Errors
    /// Not a valid name or password, or there is no Wi-Fi adapter.
    fn connect_wifi(&self, ssid: &str, password: &str, hidden: bool) -> Res<String>;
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

fn value_text(value: &Value<'_>) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.to_string()),
        Value::Value(inner) => value_text(inner),
        _ => None,
    }
}

fn value_bool(value: &Value<'_>) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Value(inner) => value_bool(inner),
        _ => None,
    }
}

fn items<'a>(value: &'a Value<'a>) -> &'a [Value<'a>] {
    match value {
        Value::Array(array) => array.inner(),
        Value::Value(inner) => items(inner),
        _ => &[],
    }
}

fn dict_entry<'a>(value: &'a Value<'a>, key: &str) -> Option<&'a Value<'a>> {
    match value {
        Value::Dict(dict) => dict.iter().find(|(k, _)| value_text(k).as_deref() == Some(key)).map(|(_, v)| v),
        Value::Value(inner) => dict_entry(inner, key),
        _ => None,
    }
}

fn bytes(value: &Value<'_>) -> Option<Vec<u8>> {
    items(value).iter().map(|v| if let Value::U8(b) = v { Some(*b) } else { None }).collect()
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
fn legacy_address(entry: &Value<'_>, family: u8) -> Option<(String, i64, String)> {
    if family == IPV4 {
        let parts: Vec<i64> = items(entry).iter().filter_map(dbus::value_integer).collect();
        let (address, prefix, gateway) = (*parts.first()?, *parts.get(1)?, parts.get(2).copied().unwrap_or(0));
        let as_u32 = |n: i64| u32::try_from(n).unwrap_or(0);
        let gateway = if gateway == 0 { String::new() } else { ipaddr::from_legacy_v4(as_u32(gateway)) };
        return Some((ipaddr::from_legacy_v4(as_u32(address)), prefix, gateway));
    }
    let Value::Structure(structure) = entry else { return None };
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

fn owned(value: Value<'_>) -> Res<OwnedValue> {
    value.try_into_owned().map_err(|err| SettingError(err.to_string()))
}

fn text_value(text: &str) -> OwnedValue {
    OwnedValue::from(Str::from(text.to_owned()))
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
    let entry: HashMap<String, Value<'static>> = [
        ("address".to_owned(), Value::from(fixed.interface.ip.without_zone().ntop())),
        ("prefix".to_owned(), Value::from(fixed.interface.prefix)),
    ]
    .into_iter()
    .collect();
    props.insert("address-data".to_owned(), owned(Value::from(vec![entry]))?);
    if let Some(gateway) = &fixed.gateway {
        props.insert("gateway".to_owned(), text_value(&gateway.ntop()));
    }
    if !fixed.servers.is_empty() {
        let servers: Vec<String> = fixed.servers.iter().map(Ip::ntop).collect();
        props.insert("dns-data".to_owned(), owned(Value::from(servers))?);
    }
    Ok(())
}

/// Join automatically.
pub fn apply_autoconnect(settings: &mut nm::Settings, enabled: bool) {
    setting_mut(settings, "connection").insert("autoconnect".to_owned(), OwnedValue::from(enabled));
}

/// Metered (an `NMMetered` value).
pub fn apply_metered(settings: &mut nm::Settings, value: i32) {
    setting_mut(settings, "connection").insert("metered".to_owned(), OwnedValue::from(value));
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
    proxy.insert("method".to_owned(), OwnedValue::from(if url.is_empty() { PROXY_NONE } else { PROXY_AUTO }));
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
    wifi.insert("ssid".to_owned(), owned(Value::from(ssid.as_bytes().to_vec()))?);
    wifi.insert("mac-address-denylist".to_owned(), owned(Value::from(Vec::<String>::new()))?);
    if hidden {
        wifi.insert("hidden".to_owned(), OwnedValue::from(true));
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
        return Err(SettingError::new("choose an existing .ovpn (OpenVPN) or .conf (WireGuard) file"));
    };
    let Some(nmcli) = tools::which(nmcli) else { return Err(SettingError::new("nmcli is not installed")) };
    let file = path.to_string_lossy().into_owned();
    let args = ["connection", "import", "type", kind, "file", file.as_str()];
    let failed = |reason: &str| SettingError(format!("the VPN was not imported: {reason}"));
    match run_for(&nmcli, &args, timeout) {
        Err(err) => Err(failed(&err.to_string())),
        Ok(None) => Err(failed("nmcli did not answer")),
        Ok(Some((false, out, err))) => Err(failed(if strip(&err).is_empty() { strip(&out) } else { strip(&err) })),
        Ok(Some((true, _, _))) => Ok(format!("Imported {}", path.file_stem().map_or_default(|s| s.to_string_lossy()))),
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
}

/// Saved connections (of `kinds`), by name.
fn profiles_of(nm: &Nm, kinds: Option<&[&str]>) -> Vec<Profile> {
    let active: Vec<String> = nm.active_connections().into_iter().map(|a| a.uuid).collect();
    let mut found: Vec<Profile> = nm
        .connections()
        .iter()
        .filter_map(|c| {
            let kind = text_of(c.settings.get("connection"), "type").unwrap_or_default();
            kinds.is_none_or(|k| k.contains(&kind.as_str())).then(|| Profile {
                uuid: c.uuid(),
                name: c.id(),
                active: active.contains(&c.uuid()),
                kind,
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
        let path = folder.join("nmcli");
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
        let choose = Err(SettingError::new("choose an existing .ovpn (OpenVPN) or .conf (WireGuard) file"));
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
                    owned(Value::from(inner.fixed_array::<u8>().unwrap().to_vec())).unwrap()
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
}
