// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NetworkManager for the bar, its network flyout and Settings: NetworkManager's objects, cached and kept current by its own
//! signals, as libnm's `NMClient` kept them for the Python bar.
//!
//! The objects come from NetworkManager's object manager (`/org/freedesktop`), each connection profile's settings from
//! its `GetSettings`, and every change NetworkManager announces is applied to the cache. Listeners are told what
//! changed in the terms libnm's signals used (a manager property, a connection added or removed, a device's
//! property, its access points, its state), so the bar and the flyout follow exactly what they followed through
//! libnm. The accessors reproduce libnm's: a profile's settings, an access point's SSID as text
//! (`nm_utils_ssid_to_utf8`), whether a profile fits an access point (`nm_access_point_connection_valid`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures_channel::oneshot;
use indexmap::IndexMap;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::dbus::{self, CallError, Props, Subscription};

/// NetworkManager's bus name.
pub const NM: &str = "org.freedesktop.NetworkManager";
/// NetworkManager's manager object.
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const ROOT: &str = "/org/freedesktop";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
/// NetworkManager saved connection D-Bus interface.
pub const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
/// An active connection's interface.
pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";
const IP6_CONFIG: &str = "org.freedesktop.NetworkManager.IP6Config";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
/// NetworkManager `Update2` flag: save to disk (`NM_SETTINGS_UPDATE2_FLAG_TO_DISK`).
pub const UPDATE2_TO_DISK: u32 = 0x1;
/// Default `firewalld` zone for untrusted public networks: finds printers, hides shared files, and blocks other inbound
/// services.
pub const ZONE_PUBLIC: &str = "public";
/// `firewalld` zone for trusted private networks (home/work LAN discovery, `AirPrint`, SMB).
pub const ZONE_PRIVATE: &str = "home";

/// Whether a NetworkManager `connection.zone` value represents a trusted private network.
#[must_use]
pub fn is_private_zone(zone: &str) -> bool {
    matches!(zone, "home" | "work" | "internal" | "trusted")
}
const CALL_TIMEOUT: Duration = Duration::from_secs(25); // libnm's default D-Bus timeout
/// NetworkManager's device types.
pub const DEVICE_TYPE_ETHERNET: i64 = 1;
/// A Wi-Fi adapter.
pub const DEVICE_TYPE_WIFI: i64 = 2;
/// A cellular WWAN modem (`NM_DEVICE_TYPE_MODEM`).
pub const DEVICE_TYPE_MODEM: i64 = 8;
/// `NM_DEVICE_STATE_ACTIVATED`.
pub const DEVICE_STATE_ACTIVATED: u32 = 100;
/// `NM_802_11_MODE_UNKNOWN`, `ADHOC`, `INFRA`, `AP`.
pub const MODE_UNKNOWN: i64 = 0;
const MODE_ADHOC: i64 = 1;
const MODE_INFRA: i64 = 2;
/// The adapter is a hotspot.
pub const MODE_AP: i64 = 3;
/// `NM_802_11_AP_FLAGS_PRIVACY`.
pub const AP_FLAGS_PRIVACY: i64 = 0x1;
const SEC_PAIR_WEP40: i64 = 0x1;
const SEC_PAIR_WEP104: i64 = 0x2;
const SEC_PAIR_TKIP: i64 = 0x4;
const SEC_PAIR_CCMP: i64 = 0x8;
const SEC_GROUP_WEP40: i64 = 0x10;
const SEC_GROUP_WEP104: i64 = 0x20;
const SEC_GROUP_TKIP: i64 = 0x40;
const SEC_GROUP_CCMP: i64 = 0x80;
/// `NM_802_11_AP_SEC_KEY_MGMT_PSK`.
pub const SEC_KEY_MGMT_PSK: i64 = 0x100;
/// `NM_802_11_AP_SEC_KEY_MGMT_802_1X`.
pub const SEC_KEY_MGMT_802_1X: i64 = 0x200;
/// `NM_802_11_AP_SEC_KEY_MGMT_SAE`.
pub const SEC_KEY_MGMT_SAE: i64 = 0x400;
/// `NM_802_11_AP_SEC_KEY_MGMT_OWE`.
pub const SEC_KEY_MGMT_OWE: i64 = 0x800;
const SEC_KEY_MGMT_OWE_TM: i64 = 0x1000;
const SEC_KEY_MGMT_EAP_SUITE_B_192: i64 = 0x2000;
const FREQ_MIN_2GHZ: i64 = 2412;
const FREQ_MAX_2GHZ: i64 = 2484;
const FREQ_MIN_5GHZ: i64 = 4915;
const FREQ_MAX_5GHZ: i64 = 5825;
const FREQ_MIN_6GHZ: i64 = 5955;
const FREQ_MAX_6GHZ: i64 = 7115;
/// `NM_CONNECTIVITY_PORTAL` and `NM_CONNECTIVITY_LIMITED`.
pub const CONNECTIVITY_PORTAL: i64 = 2;
/// Limited connectivity.
pub const CONNECTIVITY_LIMITED: i64 = 3;
/// Stable NetworkManager profile ID used by NeoDesk's 1-click Wi-Fi Hotspot.
pub const HOTSPOT_PROFILE_ID: &str = "NeoDesk-Hotspot";

/// The manager's properties the bar and the flyout follow (told when NetworkManager comes or goes).
const MANAGER_PROPS: [&str; 6] =
    ["PrimaryConnection", "State", "ActiveConnections", "WirelessEnabled", "NetworkingEnabled", "Connectivity"];

/// A profile's settings (`a{sa{sv}}`): setting name, then property.
pub type Settings = HashMap<String, Props>;

/// What changed, in libnm's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The manager's properties (`notify::<name>` on the client).
    Manager(Vec<String>),
    /// A profile appeared (`connection-added`), its settings read.
    ConnectionAdded(String),
    /// A profile went (`connection-removed`).
    ConnectionRemoved(String),
    /// A device's properties (`notify::<name>` on the device).
    Device(String, Vec<String>),
    /// A Wi-Fi adapter's access points came or went (`access-point-added`/`-removed`).
    AccessPoints(String),
    /// An access point's properties (`notify::<name>` on it: its signal).
    AccessPoint(String, Vec<String>),
    /// A device's state changed (`state-changed`: new, old, reason).
    DeviceState(String, u32, u32, u32),
}

type Interfaces = IndexMap<String, Props>;

#[derive(serde::Deserialize)]
#[serde(transparent)]
struct Managed(IndexMap<OwnedObjectPath, IndexMap<String, HashMap<String, OwnedVariant>>>);

impl zbus::Type for Managed {
    const SIGNATURE: &'static zbus::Signature =
        <HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>> as zbus::Type>::SIGNATURE;
}

type Listener = Rc<dyn Fn(&Event)>;

/// NetworkManager's objects and profiles, cached; listeners hear about every change.
pub struct Nm {
    bus: Connection,
    objects: RefCell<IndexMap<String, Interfaces>>,
    settings: RefCell<HashMap<String, Settings>>,
    listeners: RefCell<Vec<(u64, Listener)>>,
    next_listener: std::cell::Cell<u64>,
    /// Activations waiting for their active connection to appear.
    waiting: RefCell<Vec<(String, oneshot::Sender<()>)>>,
    /// Activations of a new profile waiting for its settings (libnm hands back a profile once it has read them).
    waiting_settings: RefCell<Vec<(String, oneshot::Sender<()>)>>,
    subscriptions: RefCell<Vec<Subscription>>,
}

fn bytes_of(value: &Variant<'_>) -> Option<Vec<u8>> {
    match value {
        Variant::Array(array) => {
            array.iter().map(|item| if let Variant::U8(b) = item { Some(*b) } else { None }).collect()
        }
        Variant::Variant(inner) => bytes_of(inner),
        _ => None,
    }
}

/// The object paths in a property (an `ao`; empty for anything else).
#[must_use]
pub fn paths_of(value: Option<&OwnedVariant>) -> Vec<String> {
    match value.map(|v| &**v) {
        Some(Variant::Array(array)) => array.iter().map(dbus::value_string).filter(|p| !p.is_empty()).collect(),
        _ => Vec::new(),
    }
}

fn strings_of(value: Option<&OwnedVariant>) -> Vec<String> {
    match value.map(|v| &**v) {
        Some(Variant::Array(array)) => array.iter().map(dbus::value_string).collect(),
        _ => Vec::new(),
    }
}

/// A hardware address as libnm writes it from bytes: upper-case hex pairs joined by colons.
#[must_use]
pub fn hwaddr_ntoa(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// A hardware address's bytes (`nm_utils_hwaddr_aton`), or None when it is not one.
#[must_use]
pub fn hwaddr_aton(text: &str) -> Option<Vec<u8>> {
    text.split(':')
        .map(|part| (part.len() <= 2 && !part.is_empty()).then(|| u8::from_str_radix(part, 16).ok()).flatten())
        .collect()
}

/// An SSID as text (`nm_utils_ssid_to_utf8`): as it is when it is UTF-8, else converted from the system's charset,
/// ISO-8859-1 or windows-1251, in that order; libnm reads it as a C string, so it ends at a NUL byte.
#[must_use]
pub fn ssid_to_utf8(ssid: &[u8]) -> String {
    let ssid = ssid.iter().position(|b| *b == 0).map_or(ssid, |end| &ssid[..end]);
    if let Ok(text) = std::str::from_utf8(ssid) {
        return text.to_owned();
    }
    let (is_utf8, charset) = glib::charset();
    let mut encodings: Vec<String> = Vec::new();
    if !is_utf8 && let Some(charset) = charset {
        encodings.push(charset.to_string());
    }
    encodings.extend(["iso-8859-1".to_owned(), "windows-1251".to_owned()]);
    for encoding in &encodings {
        if let Ok((converted, _)) = glib::convert(ssid, "UTF-8", encoding) {
            return String::from_utf8_lossy(&converted).into_owned();
        }
    }
    ssid.iter().map(|b| if (0x20..=0x7e).contains(b) { char::from(*b) } else { '?' }).collect()
}

/// A profile, as libnm's `NMConnection` reads its settings.
#[derive(Debug, Clone, Default)]
pub struct Profile {
    /// Its object path.
    pub path: String,
    /// Its settings.
    pub settings: Settings,
}

impl Profile {
    fn get(&self, setting: &str, key: &str) -> Option<&OwnedVariant> {
        self.settings.get(setting)?.get(key)
    }

    fn text(&self, setting: &str, key: &str) -> Option<String> {
        self.get(setting, key).map(|v| dbus::value_string(v))
    }

    /// connection.id.
    #[must_use]
    pub fn id(&self) -> String {
        self.text("connection", "id").unwrap_or_default()
    }

    /// connection.uuid.
    #[must_use]
    pub fn uuid(&self) -> String {
        self.text("connection", "uuid").unwrap_or_default()
    }

    /// connection.type ("" when unset).
    #[must_use]
    pub fn connection_type(&self) -> String {
        self.text("connection", "type").unwrap_or_default()
    }

    /// connection.zone ("" for default firewalld zone, `"public"` or `"home"`).
    #[must_use]
    pub fn zone(&self) -> String {
        self.text("connection", "zone").unwrap_or_default()
    }

    /// Whether connection.type is `kind` (`nm_connection_is_type`).
    #[must_use]
    pub fn is_type(&self, kind: &str) -> bool {
        self.text("connection", "type").as_deref() == Some(kind)
    }

    /// connection.interface-name (None when unset).
    #[must_use]
    pub fn interface_name(&self) -> Option<String> {
        self.text("connection", "interface-name")
    }

    /// connection.timestamp (0 when unset).
    #[must_use]
    pub fn timestamp(&self) -> i64 {
        self.get("connection", "timestamp").and_then(|v| dbus::value_integer(v)).unwrap_or(0)
    }

    /// Whether the profile has a Wi-Fi setting.
    #[must_use]
    pub fn has_wireless(&self) -> bool {
        self.settings.contains_key("802-11-wireless")
    }

    /// Whether the profile has a wired setting.
    #[must_use]
    pub fn has_wired(&self) -> bool {
        self.settings.contains_key("802-3-ethernet")
    }

    /// 802-11-wireless.mode (None when unset).
    #[must_use]
    pub fn wireless_mode(&self) -> Option<String> {
        self.text("802-11-wireless", "mode")
    }

    /// 802-11-wireless.ssid's bytes (None when unset).
    #[must_use]
    pub fn wireless_ssid(&self) -> Option<Vec<u8>> {
        self.get("802-11-wireless", "ssid").and_then(|v| bytes_of(v))
    }

    fn mac(&self, setting: &str) -> Option<String> {
        let value = self.get(setting, "mac-address")?;
        bytes_of(value).map(|b| hwaddr_ntoa(&b)).or_else(|| Some(dbus::value_string(value))).filter(|m| !m.is_empty())
    }

    /// 802-11-wireless.mac-address as text (None when unset).
    #[must_use]
    pub fn wireless_mac(&self) -> Option<String> {
        self.mac("802-11-wireless")
    }

    /// 802-3-ethernet.mac-address as text (None when unset).
    #[must_use]
    pub fn wired_mac(&self) -> Option<String> {
        self.mac("802-3-ethernet")
    }

    /// vpn.service-type (None without a VPN setting).
    #[must_use]
    pub fn vpn_service(&self) -> Option<String> {
        self.settings.get("vpn").map(|vpn| vpn.get("service-type").map_or_default(|v| dbus::value_string(v)))
    }

    /// Whether the profile has a VPN setting.
    #[must_use]
    pub fn has_vpn(&self) -> bool {
        self.settings.contains_key("vpn")
    }
}

/// An access point as libnm reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessPoint {
    /// Its object path.
    pub path: String,
    /// Its SSID's bytes (None when it has none).
    pub ssid: Option<Vec<u8>>,
    /// Its BSSID.
    pub bssid: String,
    /// MHz.
    pub frequency: i64,
    /// Percent.
    pub strength: i64,
    /// `NM80211Mode`.
    pub mode: i64,
    /// `NM80211ApFlags`.
    pub flags: i64,
    /// WPA flags.
    pub wpa_flags: i64,
    /// RSN flags.
    pub rsn_flags: i64,
}

impl AccessPoint {
    /// The network's name as text ("" for a hidden one).
    #[must_use]
    pub fn name(&self) -> String {
        self.ssid.as_deref().map_or_default(ssid_to_utf8)
    }
}

fn match_cipher(cipher: &str, expected: &str, wpa: i64, rsn: i64, flag: i64) -> bool {
    cipher == expected && (wpa & flag != 0 || rsn & flag != 0)
}

fn ciphers_match(list: &[String], candidates: &[(&str, i64)], wpa: i64, rsn: i64) -> bool {
    list.is_empty() || list.iter().any(|c| candidates.iter().any(|(name, flag)| match_cipher(c, name, wpa, rsn, *flag)))
}

/// `nm_setting_wireless_ap_security_compatible` (libnm 1.58).
#[must_use]
pub fn security_compatible(profile: &Profile, flags: i64, wpa: i64, rsn: i64, mode: i64) -> bool {
    let Some(security) = profile.settings.get("802-11-wireless-security") else {
        if wpa == SEC_KEY_MGMT_OWE_TM || rsn == SEC_KEY_MGMT_OWE_TM {
            return true; // an OWE-TM network can be used without security
        }
        return flags & AP_FLAGS_PRIVACY == 0 && wpa == 0 && rsn == 0;
    };
    let Some(key_mgmt) = security.get("key-mgmt").map(|v| dbus::value_string(v)) else { return false };
    let pairwise = strings_of(security.get("pairwise"));
    let group = strings_of(security.get("group"));
    if key_mgmt == "none" {
        return flags & AP_FLAGS_PRIVACY != 0 && wpa == 0 && rsn == 0; // static WEP
    }
    if mode == MODE_ADHOC && (key_mgmt != "wpa-psk" || rsn & SEC_KEY_MGMT_PSK == 0) {
        return false;
    }
    if key_mgmt == "ieee8021x" {
        if flags & AP_FLAGS_PRIVACY == 0 {
            return false;
        }
        if wpa != 0 {
            if wpa & SEC_KEY_MGMT_802_1X == 0 {
                return false;
            }
            if wpa & (SEC_PAIR_WEP40 | SEC_PAIR_WEP104) == 0 || wpa & (SEC_GROUP_WEP40 | SEC_GROUP_WEP104) == 0 {
                return false;
            }
            let pair = [("wep40", SEC_PAIR_WEP40), ("wep104", SEC_PAIR_WEP104)];
            let groups = [("wep40", SEC_GROUP_WEP40), ("wep104", SEC_GROUP_WEP104)];
            return ciphers_match(&pairwise, &pair, wpa, wpa) && ciphers_match(&group, &groups, wpa, wpa);
        }
        return true;
    }
    if matches!(key_mgmt.as_str(), "wpa-psk" | "wpa-eap" | "sae" | "owe") {
        let needed = match key_mgmt.as_str() {
            "wpa-psk" => SEC_KEY_MGMT_PSK,
            "wpa-eap" => SEC_KEY_MGMT_802_1X,
            "sae" => SEC_KEY_MGMT_SAE,
            _ => SEC_KEY_MGMT_OWE | SEC_KEY_MGMT_OWE_TM,
        };
        if wpa & needed == 0 && rsn & needed == 0 {
            return false;
        }
        let pair = [("tkip", SEC_PAIR_TKIP), ("ccmp", SEC_PAIR_CCMP)];
        let groups = [
            ("wep40", SEC_GROUP_WEP40),
            ("wep104", SEC_GROUP_WEP104),
            ("tkip", SEC_GROUP_TKIP),
            ("ccmp", SEC_GROUP_CCMP),
        ];
        return ciphers_match(&pairwise, &pair, wpa, rsn) && ciphers_match(&group, &groups, wpa, rsn);
    }
    if key_mgmt == "wpa-eap-suite-b-192" {
        return rsn & SEC_KEY_MGMT_EAP_SUITE_B_192 != 0;
    }
    false
}

/// libnm's channel tables (channel, MHz), as nm-utils.c lists them.
const CHANNELS_5GHZ: [(i64, i64); 34] = [
    (32, 5160),
    (36, 5180),
    (40, 5200),
    (44, 5220),
    (48, 5240),
    (52, 5260),
    (56, 5280),
    (60, 5300),
    (64, 5320),
    (100, 5500),
    (104, 5520),
    (108, 5540),
    (112, 5560),
    (116, 5580),
    (120, 5600),
    (124, 5620),
    (128, 5640),
    (132, 5660),
    (136, 5680),
    (140, 5700),
    (144, 5720),
    (149, 5745),
    (153, 5765),
    (157, 5785),
    (161, 5805),
    (165, 5825),
    (183, 4915),
    (184, 4920),
    (185, 4925),
    (187, 4935),
    (188, 4940),
    (189, 4945),
    (192, 4960),
    (196, 4980),
];
const CHANNELS_2GHZ: [(i64, i64); 14] = [
    (1, 2412),
    (2, 2417),
    (3, 2422),
    (4, 2427),
    (5, 2432),
    (6, 2437),
    (7, 2442),
    (8, 2447),
    (9, 2452),
    (10, 2457),
    (11, 2462),
    (12, 2467),
    (13, 2472),
    (14, 2484),
];
const CHANNELS_6GHZ: [(i64, i64); 58] = [
    (1, 5955),
    (5, 5975),
    (9, 5995),
    (13, 6015),
    (17, 6035),
    (21, 6055),
    (25, 6075),
    (29, 6095),
    (33, 6115),
    (37, 6135),
    (41, 6155),
    (45, 6175),
    (49, 6195),
    (53, 6215),
    (57, 6235),
    (61, 6255),
    (65, 6275),
    (69, 6295),
    (73, 6315),
    (77, 6335),
    (81, 6355),
    (85, 6375),
    (89, 6395),
    (93, 6415),
    (97, 6435),
    (101, 6455),
    (105, 6475),
    (109, 6495),
    (113, 6515),
    (117, 6535),
    (121, 6555),
    (125, 6575),
    (129, 6595),
    (133, 6615),
    (137, 6635),
    (141, 6655),
    (145, 6675),
    (149, 6695),
    (153, 6715),
    (157, 6735),
    (161, 6755),
    (169, 6775),
    (173, 6815),
    (177, 6835),
    (181, 6855),
    (185, 6875),
    (189, 6895),
    (193, 6915),
    (197, 6935),
    (201, 6955),
    (205, 6975),
    (209, 6995),
    (213, 7015),
    (217, 7035),
    (221, 7055),
    (225, 7075),
    (229, 7095),
    (233, 7115),
];

/// The channel of a frequency (`nm_utils_wifi_freq_to_channel`), 0 when it is not in libnm's table.
#[must_use]
pub fn freq_to_channel(freq: i64) -> i64 {
    let table: &[(i64, i64)] = if freq >= FREQ_MIN_6GHZ {
        &CHANNELS_6GHZ
    } else if freq >= FREQ_MIN_5GHZ {
        &CHANNELS_5GHZ
    } else {
        &CHANNELS_2GHZ
    };
    table.iter().find(|(_, f)| *f == freq).map_or(0, |(channel, _)| *channel)
}

/// `nm_access_point_connection_valid` (libnm 1.58): whether `profile` can be used with `point`.
#[must_use]
pub fn connection_valid(point: &AccessPoint, profile: &Profile) -> bool {
    if !profile.is_type("802-11-wireless") || !profile.has_wireless() {
        return false;
    }
    let (Some(ap_ssid), Some(ssid)) = (point.ssid.as_ref(), profile.wireless_ssid()) else { return false };
    if *ap_ssid != ssid {
        return false;
    }
    if point.bssid.is_empty() {
        return false;
    }
    if let Some(bssid) = profile.get("802-11-wireless", "bssid") {
        let wanted = bytes_of(bssid).or_else(|| hwaddr_aton(&dbus::value_string(bssid)));
        if hwaddr_aton(&point.bssid).is_none() || hwaddr_aton(&point.bssid) != wanted {
            return false;
        }
    }
    if point.mode == MODE_UNKNOWN {
        return false;
    }
    if let Some(mode) = profile.wireless_mode() {
        if (mode == "infrastructure" && point.mode != MODE_INFRA) || (mode == "adhoc" && point.mode != MODE_ADHOC) {
            return false;
        }
        if mode == "ap" {
            return false; // a hotspot never matches an access point
        }
    }
    if point.frequency != 0 {
        let band = profile.text("802-11-wireless", "band");
        let range = match band.as_deref() {
            Some("a") => Some((FREQ_MIN_5GHZ, FREQ_MAX_5GHZ)),
            Some("bg") => Some((FREQ_MIN_2GHZ, FREQ_MAX_2GHZ)),
            Some("6GHz") => Some((FREQ_MIN_6GHZ, FREQ_MAX_6GHZ)),
            _ => None,
        };
        if let Some((low, high)) = range
            && !(low..=high).contains(&point.frequency)
        {
            return false;
        }
        let channel = profile.get("802-11-wireless", "channel").and_then(|v| dbus::value_integer(v)).unwrap_or(0);
        if channel != 0 && freq_to_channel(point.frequency) != channel {
            return false;
        }
    }
    security_compatible(profile, point.flags, point.wpa_flags, point.rsn_flags, point.mode)
}

/// Live runtime details for an active NetworkManager connection, read from the cached D-Bus objects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveConnectionInfo {
    /// Connection display name (`Active.Id`).
    pub name: String,
    /// Saved connection UUID.
    pub uuid: String,
    /// Saved connection D-Bus object path.
    pub profile_path: String,
    /// Kernel network interface name (e.g. `wlan0`, `enp67s0u2u4`).
    pub interface: String,
    /// NetworkManager connection type (`802-11-wireless`, `802-3-ethernet`, `vpn`, …).
    pub kind: String,
    /// Configured `connection.zone` (`""`, `"public"`, `"home"`, …).
    pub zone: String,
    /// Active IPv4 addresses in CIDR notation (e.g. `"192.0.2.10/24"`).
    pub ipv4_addresses: Vec<String>,
    /// Active IPv4 gateway ("" if none).
    pub ipv4_gateway: String,
    /// Active IPv4 DNS servers.
    pub ipv4_dns: Vec<String>,
    /// Active IPv6 addresses in CIDR notation.
    pub ipv6_addresses: Vec<String>,
    /// Active hardware MAC address.
    pub hw_address: String,
    /// Link speed in Mbps (wired `Speed` or Wi-Fi `Bitrate / 1000`).
    pub speed_mbps: Option<u32>,
    /// Active Wi-Fi SSID (when wireless).
    pub ssid: String,
    /// Active Wi-Fi BSSID (when wireless).
    pub bssid: String,
    /// Active Wi-Fi frequency in MHz (0 when not wireless).
    pub frequency_mhz: i64,
    /// Active Wi-Fi channel (0 when unknown).
    pub channel: i64,
    /// Active Wi-Fi signal strength percent (0 when not wireless).
    pub strength: i64,
    /// Active Wi-Fi security flags `(flags, wpa_flags, rsn_flags)`.
    pub wifi_security_flags: Option<(i64, i64, i64)>,
}

fn dict_entry<'a>(value: &'a Variant<'a>, key: &str) -> Option<&'a Variant<'a>> {
    match value {
        Variant::Dict(dict) => dict.iter().find(|(k, _)| dbus::value_string(k) == key).map(|(_, v)| v),
        Variant::Variant(inner) => dict_entry(inner, key),
        _ => None,
    }
}

fn parse_ip_addresses(props: &Props) -> Vec<String> {
    let Some(Variant::Array(entries)) = props.get("AddressData").map(|v| &**v) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let addr = dict_entry(entry, "address").map(dbus::value_string).filter(|s| !s.is_empty())?;
            let prefix = dict_entry(entry, "prefix").and_then(dbus::value_integer).unwrap_or(0);
            Some(if prefix > 0 { format!("{addr}/{prefix}") } else { addr })
        })
        .collect()
}

fn parse_ip_nameservers(props: &Props) -> Vec<String> {
    let Some(Variant::Array(entries)) = props.get("NameserverData").map(|v| &**v) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| dict_entry(entry, "address").map(dbus::value_string).filter(|s| !s.is_empty()))
        .collect()
}

/// An active connection as libnm reads it.
#[derive(Debug, Clone, Default)]
pub struct Active {
    /// Its object path.
    pub path: String,
    /// Its profile's object path.
    pub connection: String,
    /// Its name.
    pub id: String,
    /// Its profile's UUID.
    pub uuid: String,
    /// Its devices' object paths.
    pub devices: Vec<String>,
}

/// A device as libnm reads it.
#[derive(Debug, Clone, Default)]
pub struct Device {
    /// Its object path.
    pub path: String,
    /// `NMDeviceType`.
    pub device_type: i64,
    /// Its interface name.
    pub interface: String,
    /// `NMDeviceState`.
    pub state: u32,
    /// A Wi-Fi adapter's permanent hardware address.
    pub permanent_hw_address: String,
    /// A Wi-Fi adapter's mode.
    pub mode: i64,
    /// A Wi-Fi adapter's access point in use.
    pub active_access_point: Option<String>,
    /// A Wi-Fi adapter's access points.
    pub access_points: Vec<String>,
}

impl Nm {
    /// Follow NetworkManager on the system `bus`; the cache is filled before this returns, as libnm's `NMClient.new`
    /// filled it (empty while NetworkManager is not running: it is read when it starts, as libnm read it).
    pub async fn new(bus: Connection) -> Rc<Self> {
        let nm = Rc::new(Self {
            bus: bus.clone(),
            objects: RefCell::new(IndexMap::new()),
            settings: RefCell::new(HashMap::new()),
            listeners: RefCell::new(Vec::new()),
            next_listener: std::cell::Cell::new(0),
            waiting: RefCell::new(Vec::new()),
            waiting_settings: RefCell::new(Vec::new()),
            subscriptions: RefCell::new(Vec::new()),
        });
        let ready_rx = Self::follow(&nm);
        let _ = ready_rx.await;
        nm.fetch().await;
        nm
    }

    /// Follow NetworkManager's signals; the receiver hears once the bus is sending them.
    fn follow(nm: &Rc<Self>) -> oneshot::Receiver<()> {
        let (ready_tx, ready_rx) = oneshot::channel::<()>();
        let ready = RefCell::new(Some(ready_tx));
        let weak = Rc::downgrade(nm);
        let mut subscriptions = vec![dbus::subscribe(
            &nm.bus,
            dbus::rule(None, Some(dbus::OBJECT_MANAGER), Some("InterfacesAdded"), Some(ROOT)),
            {
                let weak = weak.clone();
                move |message| {
                    type Added = (OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>);
                    if let (Some(nm), Ok((path, interfaces))) = (weak.upgrade(), message.body().deserialize::<Added>())
                    {
                        Nm::added(&nm, path.as_str(), interfaces);
                    }
                }
            },
            move || {
                if let Some(tx) = ready.borrow_mut().take() {
                    let _ = tx.send(());
                }
            },
        )];
        subscriptions.push(dbus::subscribe(
            &nm.bus,
            dbus::rule(None, Some(dbus::OBJECT_MANAGER), Some("InterfacesRemoved"), Some(ROOT)),
            {
                let weak = weak.clone();
                move |message| {
                    if let (Some(nm), Ok((path, interfaces))) =
                        (weak.upgrade(), message.body().deserialize::<(OwnedObjectPath, Vec<String>)>())
                    {
                        nm.removed(path.as_str(), &interfaces);
                    }
                }
            },
            || {},
        ));
        subscriptions.push(dbus::subscribe(
            &nm.bus,
            dbus::rule_in(dbus::PROPERTIES, "PropertiesChanged", NM_PATH),
            {
                let weak = weak.clone();
                move |message| {
                    let path = message.header().path().map(ToString::to_string);
                    let body = message.body();
                    let args = body.deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>();
                    if let (Some(nm), Some(path), Ok((interface, changed, _gone))) = (weak.upgrade(), path, args) {
                        Nm::changed(&nm, &path, &interface, changed);
                    }
                }
            },
            || {},
        ));
        subscriptions.push(dbus::subscribe(
            &nm.bus,
            dbus::rule_in(DEVICE, "StateChanged", NM_PATH),
            {
                let weak = weak.clone();
                move |message| {
                    let path = message.header().path().map(ToString::to_string);
                    let args = message.body().deserialize::<(u32, u32, u32)>();
                    if let (Some(nm), Some(path), Ok((new, old, reason))) = (weak.upgrade(), path, args) {
                        nm.emit(&Event::DeviceState(path, new, old, reason));
                    }
                }
            },
            || {},
        ));
        subscriptions.push(dbus::subscribe(
            &nm.bus,
            dbus::rule_in(CONNECTION, "Updated", NM_PATH),
            move |message| {
                if let (Some(nm), Some(path)) = (weak.upgrade(), message.header().path().map(ToString::to_string)) {
                    Nm::fetch_settings(&nm, path, false);
                }
            },
            || {},
        ));
        let restarted = Rc::downgrade(nm);
        subscriptions.push(dbus::subscribe(
            &nm.bus,
            dbus::rule_arg0(dbus::DBUS, "NameOwnerChanged", dbus::DBUS_PATH, NM),
            move |message| {
                let Ok((_name, _old, new)) = message.body().deserialize::<(String, String, String)>() else { return };
                let Some(nm) = restarted.upgrade() else { return };
                // NetworkManager went or came back: libnm forgot its objects, or read them afresh
                nm.objects.borrow_mut().clear();
                nm.settings.borrow_mut().clear();
                if new.is_empty() {
                    nm.emit(&Event::Manager(MANAGER_PROPS.iter().map(|p| (*p).to_owned()).collect()));
                } else {
                    dbus::spawn(async move {
                        nm.fetch().await;
                        nm.emit(&Event::Manager(MANAGER_PROPS.iter().map(|p| (*p).to_owned()).collect()));
                    });
                }
            },
            || {},
        ));
        nm.subscriptions.replace(subscriptions);
        ready_rx
    }

    /// Read every object and every profile's settings (at start, and when NetworkManager comes back).
    async fn fetch(&self) {
        let reply: Result<Managed, CallError> =
            dbus::call_for(&self.bus, (NM, ROOT, dbus::OBJECT_MANAGER, "GetManagedObjects"), &(), CALL_TIMEOUT).await;
        let Ok(managed) = reply else { return }; // not running: nothing to hold until it starts
        let mut objects = IndexMap::new();
        for (path, interfaces) in managed.0 {
            objects.insert(path.to_string(), interfaces.into_iter().collect::<Interfaces>());
        }
        let connections: Vec<String> =
            objects.iter().filter(|(_, i)| i.contains_key(CONNECTION)).map(|(p, _)| p.clone()).collect();
        self.objects.replace(objects);
        for path in connections {
            if let Ok((settings,)) =
                dbus::call_for::<_, (Settings,)>(&self.bus, (NM, &path, CONNECTION, "GetSettings"), &(), CALL_TIMEOUT)
                    .await
            {
                self.settings.borrow_mut().insert(path, settings);
            }
        }
    }

    /// Start telling `listener` about every change; the returned key stops it.
    pub fn listen(&self, listener: Listener) -> u64 {
        let key = self.next_listener.get();
        self.next_listener.set(key + 1);
        self.listeners.borrow_mut().push((key, listener));
        key
    }

    /// Stop telling the listener `key`.
    pub fn unlisten(&self, key: u64) {
        self.listeners.borrow_mut().retain(|(k, _)| *k != key);
    }

    fn emit(&self, event: &Event) {
        let listeners: Vec<Listener> = self.listeners.borrow().iter().map(|(_, l)| Rc::clone(l)).collect();
        for listener in listeners {
            listener(event);
        }
    }

    fn added(this: &Rc<Self>, path: &str, interfaces: HashMap<String, HashMap<String, OwnedVariant>>) {
        let is_connection = interfaces.contains_key(CONNECTION);
        {
            let mut objects = this.objects.borrow_mut();
            let held = objects.entry(path.to_owned()).or_default();
            held.extend(interfaces);
        }
        let mut waiting = this.waiting.borrow_mut();
        let (done, rest): (Vec<_>, Vec<_>) = waiting.drain(..).partition(|(p, _)| p == path);
        *waiting = rest;
        drop(waiting);
        for (_, tx) in done {
            let _ = tx.send(());
        }
        if is_connection && this.listed_connections().iter().any(|c| c == path) {
            Nm::fetch_settings(this, path.to_owned(), true);
        }
    }

    fn removed(&self, path: &str, interfaces: &[String]) {
        let mut objects = self.objects.borrow_mut();
        if let Some(held) = objects.get_mut(path) {
            for interface in interfaces {
                held.shift_remove(interface);
            }
            if held.is_empty() {
                objects.shift_remove(path);
            }
        }
    }

    fn fetch_settings(this: &Rc<Self>, path: String, announce: bool) {
        let (bus, weak) = (this.bus.clone(), Rc::downgrade(this));
        dbus::spawn(async move {
            let reply =
                dbus::call_for::<_, (Settings,)>(&bus, (NM, &path, CONNECTION, "GetSettings"), &(), CALL_TIMEOUT).await;
            let (Some(nm), Ok((settings,))) = (weak.upgrade(), reply) else { return };
            let known = nm.settings.borrow_mut().insert(path.clone(), settings).is_some();
            nm.settings_read(&path);
            if announce && !known {
                nm.emit(&Event::ConnectionAdded(path));
            }
        });
    }

    fn changed(this: &Rc<Self>, path: &str, interface: &str, changed: HashMap<String, OwnedVariant>) {
        let names: Vec<String> = changed.keys().cloned().collect();
        let old_connections = this.listed_connections();
        let old_points = this.points_of(path);
        {
            let mut objects = this.objects.borrow_mut();
            let Some(held) = objects.get_mut(path) else { return };
            held.entry(interface.to_owned()).or_default().extend(changed);
        }
        if path == NM_PATH && interface == NM {
            this.emit(&Event::Manager(names));
        } else if path == SETTINGS_PATH && interface == SETTINGS && names.iter().any(|n| n == "Connections") {
            let now = this.listed_connections();
            for gone in old_connections.iter().filter(|c| !now.contains(c)) {
                this.settings.borrow_mut().remove(gone);
                this.emit(&Event::ConnectionRemoved(gone.clone()));
            }
            for new in now.iter().filter(|c| !old_connections.contains(c)) {
                if this.objects.borrow().get(new).is_some_and(|i| i.contains_key(CONNECTION)) {
                    Nm::fetch_settings(this, new.clone(), true);
                }
            }
        } else if interface == ACCESS_POINT {
            this.emit(&Event::AccessPoint(path.to_owned(), names));
        } else if interface == WIRELESS || interface == DEVICE {
            if interface == WIRELESS && names.iter().any(|n| n == "AccessPoints") && this.points_of(path) != old_points
            {
                this.emit(&Event::AccessPoints(path.to_owned()));
            }
            this.emit(&Event::Device(path.to_owned(), names));
        }
    }

    /// The properties of `interface` on the object at `path` (None: no such object).
    #[must_use]
    pub fn props(&self, path: &str, interface: &str) -> Option<Props> {
        self.objects.borrow().get(path)?.get(interface).cloned()
    }

    /// The manager's properties.
    #[must_use]
    pub fn manager(&self) -> Props {
        self.props(NM_PATH, NM).unwrap_or_default()
    }

    fn listed_connections(&self) -> Vec<String> {
        paths_of(self.props(SETTINGS_PATH, SETTINGS).unwrap_or_default().get("Connections"))
    }

    fn points_of(&self, device: &str) -> Vec<String> {
        paths_of(self.props(device, WIRELESS).unwrap_or_default().get("AccessPoints"))
    }

    /// An object's path if it is in the cache with `interface` (libnm hands out only objects it holds).
    fn held(&self, path: &str, interface: &str) -> Option<String> {
        (path != "/" && self.objects.borrow().get(path).is_some_and(|i| i.contains_key(interface)))
            .then(|| path.to_owned())
    }

    /// The access point at `path`, if NetworkManager has it.
    #[must_use]
    pub fn access_point(&self, path: &str) -> Option<AccessPoint> {
        let props = self.props(path, ACCESS_POINT)?;
        let int = |name: &str| dbus::integer(&props, name).unwrap_or(0);
        Some(AccessPoint {
            path: path.to_owned(),
            ssid: props.get("Ssid").and_then(|v| bytes_of(v)).filter(|b| !b.is_empty()),
            bssid: dbus::string(&props, "HwAddress"),
            frequency: int("Frequency"),
            strength: int("Strength"),
            mode: int("Mode"),
            flags: int("Flags"),
            wpa_flags: int("WpaFlags"),
            rsn_flags: int("RsnFlags"),
        })
    }

    /// The device at `path`, if NetworkManager has it.
    #[must_use]
    pub fn device(&self, path: &str) -> Option<Device> {
        let props = self.props(path, DEVICE)?;
        let wireless = self.props(path, WIRELESS).unwrap_or_default();
        Some(Device {
            path: path.to_owned(),
            device_type: dbus::integer(&props, "DeviceType").unwrap_or(0),
            interface: dbus::string(&props, "Interface"),
            state: u32::try_from(dbus::integer(&props, "State").unwrap_or(0)).unwrap_or(0),
            permanent_hw_address: dbus::string(&wireless, "PermHwAddress"),
            mode: dbus::integer(&wireless, "Mode").unwrap_or(0),
            active_access_point: self.held(&dbus::string(&wireless, "ActiveAccessPoint"), ACCESS_POINT),
            access_points: paths_of(wireless.get("AccessPoints"))
                .into_iter()
                .filter(|p| self.held(p, ACCESS_POINT).is_some())
                .collect(),
        })
    }

    /// Every device, in NetworkManager's order.
    #[must_use]
    pub fn devices(&self) -> Vec<Device> {
        paths_of(self.manager().get("Devices")).iter().filter_map(|p| self.device(p)).collect()
    }

    /// Every Wi-Fi adapter, in NetworkManager's order.
    #[must_use]
    pub fn wifi_adapters(&self) -> Vec<Device> {
        self.devices().into_iter().filter(|d| d.device_type == DEVICE_TYPE_WIFI).collect()
    }

    /// The preferred Wi-Fi adapter: `preferred` (by interface name) if present, else the first connected Wi-Fi
    /// adapter, else the first Wi-Fi adapter.
    #[must_use]
    pub fn preferred_wifi_adapter(&self, preferred: &str) -> Option<Device> {
        let adapters = self.wifi_adapters();
        if !preferred.is_empty()
            && let Some(found) = adapters.iter().find(|d| d.interface == preferred)
        {
            return Some(found.clone());
        }
        adapters
            .iter()
            .find(|d| d.state == DEVICE_STATE_ACTIVATED || d.active_access_point.is_some())
            .or_else(|| adapters.first())
            .cloned()
    }

    /// The (first) Wi-Fi adapter.
    #[must_use]
    pub fn wifi_adapter(&self) -> Option<Device> {
        self.devices().into_iter().find(|d| d.device_type == DEVICE_TYPE_WIFI)
    }

    /// The active connection at `path`, if NetworkManager has it.
    #[must_use]
    pub fn active(&self, path: &str) -> Option<Active> {
        let props = self.props(path, ACTIVE)?;
        Some(Active {
            path: path.to_owned(),
            connection: dbus::string(&props, "Connection"),
            id: dbus::string(&props, "Id"),
            uuid: dbus::string(&props, "Uuid"),
            devices: paths_of(props.get("Devices")).into_iter().filter(|p| self.held(p, DEVICE).is_some()).collect(),
        })
    }

    /// The active connections, in NetworkManager's order.
    #[must_use]
    pub fn active_connections(&self) -> Vec<Active> {
        paths_of(self.manager().get("ActiveConnections")).iter().filter_map(|p| self.active(p)).collect()
    }

    /// The profiles whose settings are read, in NetworkManager's order.
    #[must_use]
    pub fn connections(&self) -> Vec<Profile> {
        let settings = self.settings.borrow();
        self.listed_connections()
            .into_iter()
            .filter_map(|path| settings.get(&path).map(|s| Profile { path: path.clone(), settings: s.clone() }))
            .collect()
    }

    /// The profile at `path`, if its settings are read.
    #[must_use]
    pub fn connection(&self, path: &str) -> Option<Profile> {
        self.settings.borrow().get(path).map(|s| Profile { path: path.to_owned(), settings: s.clone() })
    }

    /// A manager property that is a boolean.
    #[must_use]
    pub fn manager_flag(&self, name: &str) -> bool {
        dbus::boolean(&self.manager(), name)
    }

    /// The connectivity NetworkManager found.
    #[must_use]
    pub fn connectivity(&self) -> i64 {
        dbus::integer(&self.manager(), "Connectivity").unwrap_or(0)
    }

    /// Live runtime details (IPv4/IPv6, gateway, DNS, speed, MAC, Wi-Fi radio, firewall zone) for `active`.
    #[must_use]
    pub fn live_info(&self, active: &Active) -> LiveConnectionInfo {
        let active_props = self.props(&active.path, ACTIVE).unwrap_or_default();
        let profile = self.connection(&active.connection);
        let kind = {
            let t = dbus::string(&active_props, "Type");
            if t.is_empty() { profile.as_ref().map_or_default(Profile::connection_type) } else { t }
        };
        let zone = profile.as_ref().map_or_default(Profile::zone);

        let mut info = LiveConnectionInfo {
            name: active.id.clone(),
            uuid: active.uuid.clone(),
            profile_path: active.connection.clone(),
            kind,
            zone,
            ..LiveConnectionInfo::default()
        };

        let dev_path = active.devices.first().map(String::as_str);
        if let Some(dp) = dev_path
            && let Some(dev_props) = self.props(dp, DEVICE)
        {
            info.interface = dbus::string(&dev_props, "Interface");
            info.hw_address = dbus::string(&dev_props, "HwAddress");
            if let Some(wired) = self.props(dp, WIRED) {
                let speed = dbus::integer(&wired, "Speed").unwrap_or(0);
                if speed > 0 {
                    info.speed_mbps = u32::try_from(speed).ok();
                }
                if info.hw_address.is_empty() {
                    info.hw_address = dbus::string(&wired, "HwAddress");
                }
            }
            if let Some(wireless) = self.props(dp, WIRELESS) {
                let bitrate_kbps = dbus::integer(&wireless, "Bitrate").unwrap_or(0);
                if bitrate_kbps > 0 {
                    info.speed_mbps = u32::try_from(bitrate_kbps / 1000).ok();
                }
                if info.hw_address.is_empty() {
                    info.hw_address = dbus::string(&wireless, "PermHwAddress");
                }
                let ap_path = dbus::string(&wireless, "ActiveAccessPoint");
                if let Some(ap) = self.held(&ap_path, ACCESS_POINT).and_then(|p| self.access_point(&p)) {
                    info.ssid = ap.name();
                    info.bssid = ap.bssid;
                    info.frequency_mhz = ap.frequency;
                    info.channel = freq_to_channel(ap.frequency);
                    info.strength = ap.strength;
                    info.wifi_security_flags = Some((ap.flags, ap.wpa_flags, ap.rsn_flags));
                }
            }
        }
        if info.ssid.is_empty()
            && info.kind == "802-11-wireless"
            && let Some(p) = &profile
        {
            info.ssid = p.wireless_ssid().map_or_else(|| active.id.clone(), |s| ssid_to_utf8(&s));
        }

        let ip4_path = {
            let p = dbus::string(&active_props, "Ip4Config");
            if p.is_empty() || p == "/" {
                dev_path.and_then(|dp| self.props(dp, DEVICE)).map_or_default(|d| dbus::string(&d, "Ip4Config"))
            } else {
                p
            }
        };
        if let Some(ip4) = self.held(&ip4_path, IP4_CONFIG).and_then(|p| self.props(&p, IP4_CONFIG)) {
            info.ipv4_addresses = parse_ip_addresses(&ip4);
            info.ipv4_gateway = dbus::string(&ip4, "Gateway");
            info.ipv4_dns = parse_ip_nameservers(&ip4);
        }

        let ip6_path = {
            let p = dbus::string(&active_props, "Ip6Config");
            if p.is_empty() || p == "/" {
                dev_path.and_then(|dp| self.props(dp, DEVICE)).map_or_default(|d| dbus::string(&d, "Ip6Config"))
            } else {
                p
            }
        };
        if let Some(ip6) = self.held(&ip6_path, IP6_CONFIG).and_then(|p| self.props(&p, IP6_CONFIG)) {
            info.ipv6_addresses = parse_ip_addresses(&ip6);
        }

        info
    }

    /// Update a saved connection's `connection.zone` (`"public"`, `"home"`, or `""` for default) and save to disk.
    ///
    /// NetworkManager automatically applies the new `firewalld` zone immediately for active connections.
    ///
    /// # Errors
    /// The profile is not in the cache or NetworkManager refused the update.
    pub async fn set_connection_zone(&self, profile_path: &str, zone: &str) -> Result<(), CallError> {
        let Some(profile) = self.connection(profile_path) else {
            return Err(CallError { name: None, message: "Connection profile not found".to_owned() });
        };
        let mut settings = profile.settings;
        let conn = settings.entry("connection".to_owned()).or_default();
        if zone.is_empty() {
            conn.remove("zone");
        } else {
            let val = Variant::from(zone.to_owned())
                .try_to_owned()
                .map_err(|e| CallError { name: None, message: e.to_string() })?;
            conn.insert("zone".to_owned(), val);
        }
        self.update2(profile_path, settings, UPDATE2_TO_DISK).await
    }

    // Acting ---------------------------------------------------------------------------------------------------------

    /// Wake the activations waiting for the settings of the profile at `path`.
    fn settings_read(&self, path: &str) {
        let mut waiting = self.waiting_settings.borrow_mut();
        let (done, rest): (Vec<_>, Vec<_>) = waiting.drain(..).partition(|(p, _)| p == path);
        *waiting = rest;
        drop(waiting);
        for (_, tx) in done {
            let _ = tx.send(());
        }
    }

    /// Until the settings of the profile at `path` are read (at most a call's timeout).
    async fn profile_read(&self, path: &str) {
        if self.settings.borrow().contains_key(path) {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.waiting_settings.borrow_mut().push((path.to_owned(), tx));
        let _ = glib::future_with_timeout(CALL_TIMEOUT, rx).await;
    }

    async fn appeared(&self, path: &str) {
        if self.held(path, ACTIVE).is_some() {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.waiting.borrow_mut().push((path.to_owned(), tx));
        let _ = glib::future_with_timeout(CALL_TIMEOUT, rx).await;
    }

    /// Activate `profile` (on `device`, through the access point `point`), as `activate_connection_async`.
    ///
    /// # Errors
    /// NetworkManager refused.
    pub async fn activate(
        &self,
        profile: &str,
        device: Option<&str>,
        point: Option<&str>,
    ) -> Result<Option<Active>, CallError> {
        let object = |p: Option<&str>| {
            OwnedObjectPath::try_from(p.unwrap_or("/")).unwrap_or_else(|_| OwnedObjectPath::default())
        };
        let body = (object(Some(profile)), object(device), object(point));
        let (active,): (OwnedObjectPath,) =
            dbus::call_for(&self.bus, (NM, NM_PATH, NM, "ActivateConnection"), &body, CALL_TIMEOUT).await?;
        self.appeared(active.as_str()).await;
        Ok(self.active(active.as_str()))
    }

    /// Add `settings` as a profile and activate it, as `add_and_activate_connection_async`.
    ///
    /// # Errors
    /// NetworkManager refused.
    pub async fn add_and_activate(
        &self,
        settings: HashMap<String, HashMap<String, OwnedVariant>>,
        device: &str,
        point: &str,
    ) -> Result<Option<Active>, CallError> {
        let object = |p: &str| OwnedObjectPath::try_from(p).unwrap_or_else(|_| OwnedObjectPath::default());
        let body = (settings, object(device), object(point));
        let (profile, active): (OwnedObjectPath, OwnedObjectPath) =
            dbus::call_for(&self.bus, (NM, NM_PATH, NM, "AddAndActivateConnection"), &body, CALL_TIMEOUT).await?;
        // As libnm: done once the active connection is there and the new profile it uses has been read.
        self.appeared(active.as_str()).await;
        self.profile_read(profile.as_str()).await;
        Ok(self.active(active.as_str()))
    }

    /// Deactivate an active connection.
    ///
    /// # Errors
    /// NetworkManager refused.
    pub async fn deactivate(&self, active: &str) -> Result<(), CallError> {
        let path = OwnedObjectPath::try_from(active).map_err(|e| CallError { name: None, message: e.to_string() })?;
        dbus::call(&self.bus, (NM, NM_PATH, NM, "DeactivateConnection"), &(path,), CALL_TIMEOUT).await.map(|_| ())
    }

    /// Delete a profile.
    ///
    /// # Errors
    /// NetworkManager refused.
    pub async fn delete(&self, profile: &str) -> Result<(), CallError> {
        dbus::call(&self.bus, (NM, profile, CONNECTION, "Delete"), &(), CALL_TIMEOUT).await.map(|_| ())
    }

    /// Return the currently active Wi-Fi Hotspot (`mode == "ap"`), if any.
    #[must_use]
    pub fn active_hotspot(&self) -> Option<Active> {
        self.active_connections().into_iter().find(|a| {
            self.connection(&a.connection)
                .is_some_and(|p| p.has_wireless() && p.wireless_mode().as_deref() == Some("ap"))
        })
    }

    /// Create (replacing any prior `NeoDesk-Hotspot` profile) and start a WPA2-PSK shared Wi-Fi Hotspot.
    ///
    /// # Errors
    /// Invalid SSID/passphrase or NetworkManager refused hotspot activation.
    pub async fn start_hotspot(
        &self,
        ssid: &str,
        password: &str,
        device_path: &str,
        interface: Option<&str>,
    ) -> Result<Option<Active>, CallError> {
        let settings = hotspot_settings(ssid, password, interface)?;
        for existing in self.connections() {
            if existing.id() == HOTSPOT_PROFILE_ID {
                let _ = self.delete(&existing.path).await;
            }
        }
        self.add_and_activate(settings, device_path, "/").await
    }

    /// Start a shared Wi-Fi Hotspot configured from a saved [`neodesk_core::hotspot::HotspotProfile`].
    ///
    /// # Errors
    /// Profile validation failed or NetworkManager refused activation.
    pub async fn start_hotspot_profile(
        &self,
        profile: &neodesk_core::hotspot::HotspotProfile,
        password: &str,
        device_path: &str,
        interface: Option<&str>,
        zone: &str,
    ) -> Result<Option<Active>, CallError> {
        let settings = hotspot_profile_settings(profile, password, interface, zone)?;
        for existing in self.connections() {
            if existing.id() == HOTSPOT_PROFILE_ID {
                let _ = self.delete(&existing.path).await;
            }
        }
        self.add_and_activate(settings, device_path, "/").await
    }

    /// Stop the currently active Wi-Fi Hotspot connection, if running.
    ///
    /// # Errors
    /// NetworkManager refused deactivation.
    pub async fn stop_hotspot(&self) -> Result<(), CallError> {
        if let Some(active) = self.active_hotspot() {
            self.deactivate(&active.path).await?;
        }
        Ok(())
    }

    /// Replace a profile's settings (`Update2` with `flags`, as `nm_remote_connection_update2`); the cache follows
    /// when NetworkManager announces the profile updated.
    ///
    /// # Errors
    /// NetworkManager refused.
    pub async fn update2(&self, profile: &str, settings: Settings, flags: u32) -> Result<(), CallError> {
        let args: HashMap<String, OwnedVariant> = HashMap::new();
        dbus::call(&self.bus, (NM, profile, CONNECTION, "Update2"), &(settings, flags, args), CALL_TIMEOUT)
            .await
            .map(|_| ())
    }

    /// Read a profile's secrets for `setting` (`Connection.GetSecrets`).
    ///
    /// # Errors
    /// NetworkManager refused or the caller is not authorised.
    pub async fn get_secrets(&self, profile: &str, setting: &str) -> Result<Settings, CallError> {
        let (secrets,): (Settings,) =
            dbus::call_for(&self.bus, (NM, profile, CONNECTION, "GetSecrets"), &(setting,), CALL_TIMEOUT).await?;
        Ok(secrets)
    }

    /// Ask a Wi-Fi adapter to scan.
    ///
    /// # Errors
    /// NetworkManager refused.
    pub async fn request_scan(&self, device: &str) -> Result<(), CallError> {
        let options: HashMap<String, OwnedVariant> = HashMap::new();
        dbus::call(&self.bus, (NM, device, WIRELESS, "RequestScan"), &(options,), CALL_TIMEOUT).await.map(|_| ())
    }

    /// Set a manager property that is a boolean (`dbus_set_property`), without waiting.
    pub fn set_flag(&self, name: &str, on: bool) {
        let (bus, body) = (self.bus.clone(), (NM.to_owned(), name.to_owned(), Variant::from(on)));
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (NM, NM_PATH, dbus::PROPERTIES, "Set"), &body, CALL_TIMEOUT).await;
        });
    }

    /// Turn networking on (`Enable(true)`), without waiting.
    pub fn enable(&self) {
        let bus = self.bus.clone();
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (NM, NM_PATH, NM, "Enable"), &(true,), CALL_TIMEOUT).await;
        });
    }
}

/// Linux `ARPHRD_IEEE80211_RADIOTAP` (`/sys/class/net/<iface>/type` when in monitor mode).
pub const ARPHRD_MONITOR: &str = "803";
/// Default sysfs network class folder.
pub const SYS_NET: &str = "/sys/class/net";
const IW: &str = "/usr/bin/iw";

fn read_sysfs(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).map_or_default(|t| t.trim().to_owned())
}

/// Whether `iface` is currently in 802.11 radiotap monitor mode (`/sys/class/net/<iface>/type == 803`).
#[must_use]
pub fn wifi_is_monitor(sys_net: &std::path::Path, iface: &str) -> bool {
    read_sysfs(&sys_net.join(iface).join("type")) == ARPHRD_MONITOR
}

/// Whether `iw phy <phy> info` output lists `* monitor` under `Supported interface modes`.
#[must_use]
pub fn parse_iw_supports_monitor(output: &str) -> bool {
    let mut in_modes = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Supported interface modes:") {
            in_modes = true;
            continue;
        }
        if in_modes {
            if let Some(mode) = trimmed.strip_prefix('*') {
                if mode.trim() == "monitor" {
                    return true;
                }
            } else {
                in_modes = false;
            }
        }
    }
    false
}

/// Whether `iw phy <phy> info` output lists `* AP` under `Supported interface modes`.
#[must_use]
pub fn parse_iw_supports_ap(output: &str) -> bool {
    let mut in_modes = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Supported interface modes:") {
            in_modes = true;
            continue;
        }
        if in_modes {
            if let Some(mode) = trimmed.strip_prefix('*') {
                if mode.trim() == "AP" {
                    return true;
                }
            } else {
                in_modes = false;
            }
        }
    }
    false
}

/// Whether the wireless phy backing `iface` supports Access Point (Hotspot) mode.
#[must_use]
pub fn wifi_supports_ap(sys_net: &std::path::Path, iface: &str) -> bool {
    let phy = read_sysfs(&sys_net.join(iface).join("phy80211").join("name"));
    if phy.is_empty() {
        return false;
    }
    std::process::Command::new(IW)
        .args(["phy", &phy, "info"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| parse_iw_supports_ap(&String::from_utf8_lossy(&o.stdout)))
}

/// Whether the wireless phy backing `iface` supports monitor mode.
#[must_use]
pub fn wifi_supports_monitor(sys_net: &std::path::Path, iface: &str) -> bool {
    let phy = read_sysfs(&sys_net.join(iface).join("phy80211").join("name"));
    if phy.is_empty() {
        return false;
    }
    std::process::Command::new(IW)
        .args(["phy", &phy, "info"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| parse_iw_supports_monitor(&String::from_utf8_lossy(&o.stdout)))
}

/// Read a PSK or WEP passphrase out of a `GetSecrets` response map.
#[must_use]
pub fn extract_secret(secrets: &Settings) -> Option<String> {
    let sec = secrets.get("802-11-wireless-security")?;
    for key in ["psk", "wep-key0", "password"] {
        if let Some(val) = sec.get(key) {
            let text = dbus::value_string(val);
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// Generate a clean 10-character unambiguous WPA2 hotspot passphrase using OS entropy.
#[must_use]
pub fn default_hotspot_passphrase() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz23456789";
    let mut raw = [0_u8; 10];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut f, &mut raw);
    } else {
        let nanos =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(42_u128, |d| d.as_nanos());
        for (idx, b) in raw.iter_mut().enumerate() {
            *b = ((nanos >> ((idx * 7) % 64)) & 0xff) as u8;
        }
    }
    raw.into_iter().map(|b| char::from(ALPHABET[usize::from(b) % ALPHABET.len()])).collect()
}

/// Build NetworkManager `AddAndActivateConnection` settings for a WPA2-PSK shared Wi-Fi Hotspot.
///
/// # Errors
/// Returns a [`CallError`] if `ssid` is empty / > 32 bytes or `password` is outside 8..=63 characters.
pub fn hotspot_settings(
    ssid: &str,
    password: &str,
    interface: Option<&str>,
) -> Result<HashMap<String, HashMap<String, OwnedVariant>>, CallError> {
    let ssid_clean = ssid.trim();
    if ssid_clean.is_empty() || ssid_clean.len() > 32 {
        return Err(CallError { name: None, message: "Hotspot name must be between 1 and 32 characters".to_owned() });
    }
    let pw_len = password.chars().count();
    if !(8..=63).contains(&pw_len) || password.chars().any(char::is_control) {
        return Err(CallError {
            name: None,
            message: "Hotspot password must be 8 to 63 printable characters".to_owned(),
        });
    }
    let to_val = |v: Variant<'_>| v.try_to_owned().map_err(|e| CallError { name: None, message: e.to_string() });
    let mut conn = HashMap::from([
        ("id".to_owned(), to_val(Variant::from(HOTSPOT_PROFILE_ID.to_owned()))?),
        ("uuid".to_owned(), to_val(Variant::from(glib::uuid_string_random().to_string()))?),
        ("type".to_owned(), to_val(Variant::from("802-11-wireless".to_owned()))?),
        ("autoconnect".to_owned(), to_val(Variant::from(false))?),
        ("zone".to_owned(), to_val(Variant::from(ZONE_PRIVATE.to_owned()))?),
    ]);
    if let Some(iface) = interface.filter(|s| !s.is_empty()) {
        conn.insert("interface-name".to_owned(), to_val(Variant::from(iface.to_owned()))?);
    }
    let wireless = HashMap::from([
        ("ssid".to_owned(), to_val(Variant::from(ssid_clean.as_bytes().to_vec()))?),
        ("mode".to_owned(), to_val(Variant::from("ap".to_owned()))?),
        ("band".to_owned(), to_val(Variant::from("bg".to_owned()))?),
    ]);
    let security = HashMap::from([
        ("key-mgmt".to_owned(), to_val(Variant::from("wpa-psk".to_owned()))?),
        ("proto".to_owned(), to_val(Variant::from(vec!["rsn".to_owned()]))?),
        ("pairwise".to_owned(), to_val(Variant::from(vec!["ccmp".to_owned()]))?),
        ("group".to_owned(), to_val(Variant::from(vec!["ccmp".to_owned()]))?),
        ("psk".to_owned(), to_val(Variant::from(password.to_owned()))?),
    ]);
    let mut ipv4 = HashMap::from([("method".to_owned(), to_val(Variant::from("shared".to_owned()))?)]);
    if let Some(gw_ip) = choose_non_colliding_shared_gateway(interface) {
        let addr_entry: HashMap<String, OwnedVariant> = HashMap::from([
            ("address".to_owned(), to_val(Variant::from(gw_ip))?),
            ("prefix".to_owned(), to_val(Variant::from(24_u32))?),
        ]);
        ipv4.insert("address-data".to_owned(), to_val(Variant::from(vec![addr_entry]))?);
    }
    let ipv6 = HashMap::from([("method".to_owned(), to_val(Variant::from("ignore".to_owned()))?)]);
    Ok(HashMap::from([
        ("connection".to_owned(), conn),
        ("802-11-wireless".to_owned(), wireless),
        ("802-11-wireless-security".to_owned(), security),
        ("ipv4".to_owned(), ipv4),
        ("ipv6".to_owned(), ipv6),
    ]))
}

/// Build NetworkManager `AddAndActivateConnection` settings from a [`neodesk_core::hotspot::HotspotProfile`]
/// (supporting WPA2, WPA3 SAE, Open, 5 GHz/2.4 GHz/Auto band, stealth hidden SSID, AP client isolation,
/// and enforced `firewalld` privacy/access zone).
///
/// # Errors
/// Returns a [`CallError`] if the profile SSID or passphrase fails validation.
pub fn hotspot_profile_settings(
    profile: &neodesk_core::hotspot::HotspotProfile,
    password: &str,
    interface: Option<&str>,
    zone: &str,
) -> Result<HashMap<String, HashMap<String, OwnedVariant>>, CallError> {
    let ssid_clean = profile.ssid.trim();
    if ssid_clean.is_empty() || ssid_clean.len() > 32 {
        return Err(CallError { name: None, message: "Hotspot name must be between 1 and 32 characters".to_owned() });
    }
    let is_open = profile.security == "open";
    if !is_open {
        let pw_len = password.chars().count();
        if !(8..=63).contains(&pw_len) || password.chars().any(char::is_control) {
            return Err(CallError {
                name: None,
                message: "Hotspot password must be 8 to 63 printable characters".to_owned(),
            });
        }
    }
    let to_val = |v: Variant<'_>| v.try_to_owned().map_err(|e| CallError { name: None, message: e.to_string() });
    let mut conn = HashMap::from([
        ("id".to_owned(), to_val(Variant::from(HOTSPOT_PROFILE_ID.to_owned()))?),
        ("uuid".to_owned(), to_val(Variant::from(glib::uuid_string_random().to_string()))?),
        ("type".to_owned(), to_val(Variant::from("802-11-wireless".to_owned()))?),
        ("autoconnect".to_owned(), to_val(Variant::from(false))?),
        ("zone".to_owned(), to_val(Variant::from(zone.to_owned()))?),
    ]);
    if let Some(iface) = interface.filter(|s| !s.is_empty()) {
        conn.insert("interface-name".to_owned(), to_val(Variant::from(iface.to_owned()))?);
    }
    let mut wireless = HashMap::from([
        ("ssid".to_owned(), to_val(Variant::from(ssid_clean.as_bytes().to_vec()))?),
        ("mode".to_owned(), to_val(Variant::from("ap".to_owned()))?),
    ]);
    if matches!(profile.band.as_str(), "a" | "bg") {
        wireless.insert("band".to_owned(), to_val(Variant::from(profile.band.clone()))?);
    }
    if profile.hidden_ssid {
        wireless.insert("hidden".to_owned(), to_val(Variant::from(true))?);
    }
    if profile.ap_isolation {
        wireless.insert("ap-isolation".to_owned(), to_val(Variant::from(1_i32))?);
    }
    let mut ipv4 = HashMap::from([("method".to_owned(), to_val(Variant::from("shared".to_owned()))?)]);
    if let Some(gw_ip) = choose_non_colliding_shared_gateway(interface) {
        let addr_entry: HashMap<String, OwnedVariant> = HashMap::from([
            ("address".to_owned(), to_val(Variant::from(gw_ip))?),
            ("prefix".to_owned(), to_val(Variant::from(24_u32))?),
        ]);
        ipv4.insert("address-data".to_owned(), to_val(Variant::from(vec![addr_entry]))?);
    }
    let ipv6 = HashMap::from([("method".to_owned(), to_val(Variant::from("ignore".to_owned()))?)]);
    let mut map = HashMap::from([
        ("connection".to_owned(), conn),
        ("802-11-wireless".to_owned(), wireless),
        ("ipv4".to_owned(), ipv4),
        ("ipv6".to_owned(), ipv6),
    ]);
    if !is_open {
        let security = if profile.security == "wpa3" {
            HashMap::from([
                ("key-mgmt".to_owned(), to_val(Variant::from("sae".to_owned()))?),
                ("psk".to_owned(), to_val(Variant::from(password.to_owned()))?),
            ])
        } else {
            HashMap::from([
                ("key-mgmt".to_owned(), to_val(Variant::from("wpa-psk".to_owned()))?),
                ("proto".to_owned(), to_val(Variant::from(vec!["rsn".to_owned()]))?),
                ("pairwise".to_owned(), to_val(Variant::from(vec!["ccmp".to_owned()]))?),
                ("group".to_owned(), to_val(Variant::from(vec!["ccmp".to_owned()]))?),
                ("psk".to_owned(), to_val(Variant::from(password.to_owned()))?),
            ])
        };
        map.insert("802-11-wireless-security".to_owned(), security);
    }
    Ok(map)
}

/// If `10.42.0.0/24` (NetworkManager's default `ipv4.method=shared` subnet) is already assigned to
/// another interface — for example when this machine receives upstream Internet over Thunderbolt or
/// USB Internet Sharing — choose the first free `10.42.<N>.1` gateway so chaining Sharing -> Hotspot
/// never creates an overlapping route collision.
fn choose_non_colliding_shared_gateway(exclude_iface: Option<&str>) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/ip").args(["-4", "-o", "addr", "show"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    pick_non_colliding_shared_gateway(&String::from_utf8_lossy(&out.stdout), exclude_iface)
}

fn pick_non_colliding_shared_gateway(ip_output: &str, exclude_iface: Option<&str>) -> Option<String> {
    let mut used_third_octets = std::collections::HashSet::new();
    for line in ip_output.lines() {
        let mut parts = line.split_whitespace();
        let _idx = parts.next();
        let Some(iface) = parts.next() else { continue };
        if exclude_iface.is_some_and(|ex| ex == iface) {
            continue;
        }
        let Some(cidr) = parts.skip_while(|t| *t != "inet").nth(1) else { continue };
        let Some(ip) = cidr.split('/').next() else { continue };
        let octets: Vec<&str> = ip.split('.').collect();
        if octets.len() == 4
            && octets[0] == "10"
            && octets[1] == "42"
            && let Ok(third) = octets[2].parse::<u8>()
        {
            used_third_octets.insert(third);
        }
    }
    if !used_third_octets.contains(&0) {
        return None;
    }
    (1_u8..=250).find(|n| !used_third_octets.contains(n)).map(|n| format!("10.42.{n}.1"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(settings: &[(&str, &[(&str, Variant<'static>)])]) -> Profile {
        let mut all = Settings::new();
        for (name, props) in settings {
            let props: Props = props.iter().map(|(k, v)| ((*k).to_owned(), v.try_to_owned().unwrap())).collect();
            all.insert((*name).to_owned(), props);
        }
        Profile { path: "/p".to_owned(), settings: all }
    }

    fn point(security: i64) -> AccessPoint {
        AccessPoint {
            path: "/ap".into(),
            ssid: Some(b"Home".to_vec()),
            bssid: "aa:bb:cc:dd:ee:ff".into(),
            frequency: 5180,
            strength: 80,
            mode: 2,
            flags: i64::from(security != 0),
            wpa_flags: security,
            rsn_flags: security,
        }
    }

    #[test]
    fn a_saved_profile_fits_its_network() {
        let saved = profile(&[
            ("connection", &[("type", Variant::from("802-11-wireless")), ("id", Variant::from("Home"))]),
            (
                "802-11-wireless",
                &[("ssid", Variant::from(b"Home".to_vec())), ("mode", Variant::from("infrastructure"))],
            ),
            ("802-11-wireless-security", &[("key-mgmt", Variant::from("wpa-psk"))]),
        ]);
        assert!(connection_valid(&point(SEC_KEY_MGMT_PSK), &saved));
        assert!(!connection_valid(&point(0), &saved)); // the network became open: not this profile
        let mut other = point(SEC_KEY_MGMT_PSK);
        other.ssid = Some(b"Cafe".to_vec());
        assert!(!connection_valid(&other, &saved));
    }

    #[test]
    fn ssids_and_addresses_read_as_libnm_reads_them() {
        assert_eq!(ssid_to_utf8(b"Caf\xe9"), "Café");
        assert_eq!(ssid_to_utf8("Wi-Fi ✓".as_bytes()), "Wi-Fi ✓");
        assert_eq!(ssid_to_utf8(b"Home\0"), "Home"); // a C string, as libnm returns it
        assert_eq!(ssid_to_utf8(b"Ho\0me"), "Ho");
        assert_eq!(ssid_to_utf8(b"Caf\xe9\0z"), "Café");
        assert_eq!(hwaddr_ntoa(&[0x11, 0xab, 0, 1, 2, 3]), "11:AB:00:01:02:03");
        assert_eq!(hwaddr_aton("aa:bb:cc:dd:ee:ff"), Some(vec![0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]));
        assert_eq!(freq_to_channel(2437), 6);
        assert_eq!(freq_to_channel(5180), 36);
    }

    #[test]
    fn hotspot_settings_validates_inputs_and_builds_ap_shared_profile() {
        let pw = default_hotspot_passphrase();
        assert_eq!(pw.len(), 10);
        assert!(hotspot_settings("", &pw, None).is_err());
        assert!(hotspot_settings("MyHotspot", &pw[..5], None).is_err());
        let cfg = hotspot_settings("NeoDesk-Air", &pw, Some("wlan0")).expect("valid hotspot");
        assert_eq!(dbus::value_string(&cfg["connection"]["id"]), HOTSPOT_PROFILE_ID);
        assert_eq!(dbus::value_string(&cfg["802-11-wireless"]["mode"]), "ap");
        assert_eq!(dbus::value_string(&cfg["ipv4"]["method"]), "shared");
        assert_eq!(dbus::value_string(&cfg["802-11-wireless-security"]["psk"]), pw);

        let guest = neodesk_core::hotspot::HotspotProfile::guest("TestBox");
        let gcfg = hotspot_profile_settings(&guest, &pw, Some("wlan0"), "neodesk-shared-isolated")
            .expect("valid guest profile");
        assert_eq!(dbus::value_string(&gcfg["connection"]["zone"]), "neodesk-shared-isolated");
        assert_eq!(dbus::value_integer(&gcfg["802-11-wireless"]["ap-isolation"]), Some(1));
        assert!(parse_iw_supports_ap(
            "Wiphy phy0\n\tSupported interface modes:\n\t\t * managed\n\t\t * AP\n\tBand 1:\n"
        ));
        assert!(!parse_iw_supports_ap("Wiphy phy0\n\tSupported interface modes:\n\t\t * managed\n\tBand 1:\n"));
        // Chained sharing subnet collision avoidance:
        let tb_uplink = "2: thunderbolt0    inet 10.42.0.190/24 brd 10.42.0.255 scope global thunderbolt0\n";
        assert_eq!(pick_non_colliding_shared_gateway(tb_uplink, Some("wlp9s0")).as_deref(), Some("10.42.1.1"));
        assert_eq!(pick_non_colliding_shared_gateway(tb_uplink, Some("thunderbolt0")), None);
    }
}
