// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Wi-Fi and VPN flyout of the network item, recreated from desktop-menus' wifi-menu
//! (`neodesk.bar.flyouts.network`).
//!
//! wifi-menu was a front end for networkmanager-dmenu; this does the same work with NetworkManager in the bar's
//! process, keeping every row, label, order and notification:
//!
//! ```text
//! WI-FI NETWORKS  the strongest access point of each network (and the one in use), its security, band and signal
//! VPN             VPN and WireGuard profiles; choose one to connect or disconnect
//! WIRED           wired profiles, without those bound to links inside the machine (the T2 bridge Touch ID uses)
//! ACTIONS         rescan, show the current password, saved connections, network settings, forget a saved
//!                 connection, Wi-Fi on/off, and the login page of a hotel or café network
//! ```
//!
//! What networkmanager-dmenu asked with fuzzel (which of two profiles, which one to forget, are you sure) is asked in
//! flyouts of the same style, and a new network's password is asked by NeoDesk's own password agent, as
//! NetworkManager asks for every other secret. The flyout follows NetworkManager while it is open.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use neodesk_core::adblock;
use zbus::{OwnedVariant, Variant};

use super::frame::{
    self, Action, Anchor, Column, Flyout, HeaderToggle, Item, KeyHandler, Menu, MenuSpec, Section, cells, label,
};
use crate::dbus;
use crate::dbus::notify::{Notifier, Urgency};
use crate::log;
use crate::nm::{self, AccessPoint, Active, Device, Event, Nm, Profile};

/// The flyout's layer namespace.
pub const NAME: &str = "wifi-menu";
const TITLE: &str = "Wi-Fi & VPN";
const PLACEHOLDER: &str = "Search Wi-Fi & VPN";
pub use crate::nm::{
    SYS_NET, extract_secret, parse_iw_supports_ap, parse_iw_supports_monitor, wifi_is_monitor, wifi_supports_ap,
    wifi_supports_monitor,
};
const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const PKEXEC: &str = "/usr/bin/pkexec";
const MAX_SSID_BYTES: usize = 32;
const WPA_MIN_LEN: usize = 8;
const WPA_MAX_LEN: usize = 63;
const DEVICE_STATE_DISCONNECTED: u32 = 30;
const DEVICE_STATE_FAILED: u32 = 120;
const EAP_CHOICES: [(&str, &str, &str); 3] =
    [("peap", "mschapv2", "PEAP (MSCHAPv2)"), ("ttls", "pap", "TTLS (PAP)"), ("ttls", "mschapv2", "TTLS (MSCHAPv2)")];
const HIDDEN_SECURITY_CHOICES: [(&str, &str); 3] =
    [("WPA2", "WPA2 / WPA3 Personal"), ("WPA3", "WPA3 Only (SAE)"), ("--", "Open (no password)")];
/// USB product names of machine-internal network links.
const INTERNAL_PRODUCTS: [&str; 2] = ["T2 Controller", "iBridge"];
/// `[nmdm] rescan_delay`.
const RESCAN_DELAY: Duration = Duration::from_secs(5);
/// networkmanager-dmenu's default `notification_timeout`.
const NOTIFY_TIMEOUT_MS: i32 = 5000;
const ACTIVATION_WAIT_S: u32 = 30;
const BAND_24_LIMIT: i64 = 3000;
const BAND_5_LIMIT: i64 = 5925;
const VPN_TYPES: [(&str, &str); 8] = [
    ("openvpn", "OpenVPN"),
    ("openconnect", "OpenConnect"),
    ("vpnc", "Cisco IPsec"),
    ("l2tp", "L2TP"),
    ("pptp", "PPTP"),
    ("strongswan", "IPsec"),
    ("fortisslvpn", "Fortinet"),
    ("sstp", "SSTP"),
];
/// The table's columns (compact 3-column layout matching the 400 px uniform flyout width).
pub const COLUMNS: [Column; 3] =
    [Column::name("name"), Column::dim("detail").with_max_chars(18), Column::meter("signal")];
/// The page NeoDesk opens for a hotel or café network's sign-in (`settings.backends.network.PORTAL_PAGE`).
pub const PORTAL_PAGE: &str = "http://neverssl.com/";
const PORTAL_FIRST: f64 = -1.0;
const PORTAL_LATER: f64 = 1.5;
/// Where wifi-menu sorted rows it had no label for.
const OTHER_PROFILES: f64 = 9.0;
const VPN_SETTING: &str = "vpn";
const WIREGUARD_SETTING: &str = "wireguard";
const WIRED_SETTING: &str = "802-3-ethernet";
const VLAN_SETTING: &str = "vlan";
const GSM_SETTING: &str = "gsm";
const BLUETOOTH_SETTING: &str = "bluetooth";

/// Compact band + security detail for a Wi-Fi row (e.g. `"5 GHz · WPA2"` or `"2.4 GHz · Open"`).
#[must_use]
pub fn network_detail(freq_mhz: i64, sec: &str) -> String {
    let band_str = band(freq_mhz);
    let sec_str = if sec == "--" { "Open" } else { sec };
    if band_str.is_empty() {
        sec_str.to_owned()
    } else if sec_str.is_empty() {
        band_str.to_owned()
    } else {
        format!("{band_str} \u{00b7} {sec_str}")
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).map_or_default(|t| t.trim().to_owned())
}

/// The most recent `connection.timestamp` among saved Wi-Fi profiles matching `point` and `adapter` (0 if none).
#[must_use]
pub fn recent_timestamp(point: &AccessPoint, adapter: &Device, connections: &[Profile]) -> i64 {
    connections
        .iter()
        .filter(|c| c.has_wireless() && matches_adapter(c, adapter) && nm::connection_valid(point, c))
        .map(Profile::timestamp)
        .max()
        .unwrap_or(0)
}

/// Read the configured default Wi-Fi interface name (empty when unset).
fn configured_default_interface() -> String {
    neodesk_core::paths::resolve()
        .ok()
        .and_then(|dirs| neodesk_core::config::load(&dirs.config_file()).ok())
        .map_or_default(|cfg| cfg.network.default_wifi_interface)
}

/// Save `iface` as `[network] default_wifi_interface` in `config.toml`.
fn save_default_interface(iface: &str) -> Result<(), String> {
    let dirs = neodesk_core::paths::resolve().map_err(|e| e.to_string())?;
    let path = dirs.config_file();
    let mut cfg = neodesk_core::config::load(&path).unwrap_or_default();
    iface.clone_into(&mut cfg.network.default_wifi_interface);
    neodesk_core::config::write(&cfg, &path).map_err(|e| e.to_string())
}

/// Append a Wi-Fi interface selector row to `card` when more than one Wi-Fi adapter is present.
fn build_interface_picker(card: &gtk4::Box, adapters: &[Device], current: &str) -> Option<gtk4::DropDown> {
    if adapters.len() <= 1 {
        return None;
    }
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl = gtk4::Label::builder().label("Interface").xalign(0.0).hexpand(true).build();
    lbl.add_css_class("setting-label");
    let names: Vec<&str> = adapters.iter().map(|d| d.interface.as_str()).collect();
    let dropdown = gtk4::DropDown::from_strings(&names);
    if let Some(pos) = adapters.iter().position(|d| d.interface == current) {
        dropdown.set_selected(u32::try_from(pos).unwrap_or(0));
    }
    neodesk_core::a11y::label_dropdown_with(&dropdown, &lbl, None);
    row.append(&lbl);
    row.append(&dropdown);
    card.append(&row);
    Some(dropdown)
}

struct HiddenForm {
    card: gtk4::Box,
    ssid: gtk4::Entry,
    security: gtk4::DropDown,
    password: gtk4::PasswordEntry,
    autoconnect: gtk4::CheckButton,
    iface: Option<gtk4::DropDown>,
    error: gtk4::Label,
    cancel: gtk4::Button,
    connect: gtk4::Button,
}

fn build_hidden_form(adapters: &[Device], current_iface: &str, initial_sec: Option<&str>) -> HiddenForm {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("panel");
    card.add_css_class("overlay-card");
    let heading = gtk4::Label::builder().label("Connect to Hidden Network").xalign(0.0).build();
    heading.add_css_class("title");
    card.append(&heading);
    let subtitle = gtk4::Label::builder()
        .label("Enter the exact network name (SSID) and security settings")
        .xalign(0.0)
        .wrap(true)
        .build();
    subtitle.add_css_class("setting-detail");
    card.append(&subtitle);

    let ssid = gtk4::Entry::builder().placeholder_text("Network Name (SSID)").hexpand(true).build();
    ssid.update_property(&[gtk4::accessible::Property::Label("Hidden Network Name")]);
    card.append(&ssid);

    let sec_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sec_lbl = gtk4::Label::builder().label("Security").xalign(0.0).hexpand(true).build();
    sec_lbl.add_css_class("setting-label");
    let sec_labels: Vec<&str> = HIDDEN_SECURITY_CHOICES.iter().map(|(_, lbl)| *lbl).collect();
    let security = gtk4::DropDown::from_strings(&sec_labels);
    let initial_idx = match initial_sec {
        Some("--") => 2_u32,
        Some(s) if s.contains("WPA3") && !s.contains("WPA2") && !s.contains("WPA1") => 1_u32,
        _ => 0_u32,
    };
    security.set_selected(initial_idx);
    neodesk_core::a11y::label_dropdown_with(&security, &sec_lbl, None);
    sec_row.append(&sec_lbl);
    sec_row.append(&security);
    card.append(&sec_row);

    let password = gtk4::PasswordEntry::builder().show_peek_icon(true).hexpand(true).build();
    password.set_placeholder_text(Some("Wi-Fi Password"));
    password.update_property(&[gtk4::accessible::Property::Label("Hidden Network Password")]);
    password.set_visible(initial_idx != 2);
    card.append(&password);
    let pw_vis = password.clone();
    security.connect_selected_notify(move |dd| {
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        let is_open = HIDDEN_SECURITY_CHOICES.get(idx).is_some_and(|(code, _)| *code == "--");
        pw_vis.set_visible(!is_open);
    });

    let autoconnect = gtk4::CheckButton::with_label("Connect Automatically");
    autoconnect.set_active(true);
    card.append(&autoconnect);
    let iface = build_interface_picker(&card, adapters, current_iface);

    let error = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
    error.add_css_class("error");
    card.append(&error);

    let buttons =
        gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
    let cancel = gtk4::Button::with_label("Cancel");
    cancel.add_css_class("pill");
    let connect = gtk4::Button::with_label("Connect");
    connect.add_css_class("pill");
    connect.add_css_class("primary");
    buttons.append(&cancel);
    buttons.append(&connect);
    card.append(&buttons);

    HiddenForm { card, ssid, security, password, autoconnect, iface, error, cancel, connect }
}

struct EnterpriseForm {
    card: gtk4::Box,
    eap: gtk4::DropDown,
    identity: gtk4::Entry,
    password: gtk4::PasswordEntry,
    ca_cert: gtk4::Entry,
    autoconnect: gtk4::CheckButton,
    iface: Option<gtk4::DropDown>,
    error: gtk4::Label,
    cancel: gtk4::Button,
    connect: gtk4::Button,
}

fn build_enterprise_form(ssid: &str, sec: &str, adapters: &[Device], current_iface: &str) -> EnterpriseForm {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("panel");
    card.add_css_class("overlay-card");
    let heading = gtk4::Label::builder().label(format!("Connect to {ssid}")).xalign(0.0).build();
    heading.add_css_class("title");
    card.append(&heading);
    let subtitle = gtk4::Label::builder().label(format!("Enterprise Security: {sec}")).xalign(0.0).build();
    subtitle.add_css_class("setting-detail");
    card.append(&subtitle);

    let eap_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let eap_lbl = gtk4::Label::builder().label("EAP Method").xalign(0.0).hexpand(true).build();
    eap_lbl.add_css_class("setting-label");
    let eap_labels: Vec<&str> = EAP_CHOICES.iter().map(|(_, _, lbl)| *lbl).collect();
    let eap = gtk4::DropDown::from_strings(&eap_labels);
    neodesk_core::a11y::label_dropdown_with(&eap, &eap_lbl, None);
    eap_row.append(&eap_lbl);
    eap_row.append(&eap);
    card.append(&eap_row);

    let identity = gtk4::Entry::builder().placeholder_text("Username / Identity").hexpand(true).build();
    identity.update_property(&[gtk4::accessible::Property::Label(&format!("Username for {ssid}"))]);
    card.append(&identity);

    let password = gtk4::PasswordEntry::builder().show_peek_icon(true).hexpand(true).build();
    password.set_placeholder_text(Some("Password"));
    password.update_property(&[gtk4::accessible::Property::Label(&format!("Password for {ssid}"))]);
    card.append(&password);

    let ca_cert = gtk4::Entry::builder()
        .placeholder_text("CA Certificate Path (optional — uses system CA)")
        .hexpand(true)
        .build();
    ca_cert.update_property(&[gtk4::accessible::Property::Label("CA certificate path")]);
    card.append(&ca_cert);

    let autoconnect = gtk4::CheckButton::with_label("Connect Automatically");
    autoconnect.set_active(true);
    card.append(&autoconnect);
    let iface = build_interface_picker(&card, adapters, current_iface);

    let error = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
    error.add_css_class("error");
    card.append(&error);

    let buttons =
        gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
    let cancel = gtk4::Button::with_label("Cancel");
    cancel.add_css_class("pill");
    let connect = gtk4::Button::with_label("Connect");
    connect.add_css_class("pill");
    connect.add_css_class("primary");
    buttons.append(&cancel);
    buttons.append(&connect);
    card.append(&buttons);

    EnterpriseForm { card, eap, identity, password, ca_cert, autoconnect, iface, error, cancel, connect }
}

/// Interface names and MAC addresses of links internal to the machine.
#[must_use]
pub fn internal_links(sys_net: &Path) -> (HashSet<String>, HashSet<String>) {
    let (mut names, mut macs) = (HashSet::new(), HashSet::new());
    if let Ok(entries) = std::fs::read_dir(sys_net) {
        for link in entries.flatten() {
            let product = read(&link.path().join("device").join("..").join("product"));
            if INTERNAL_PRODUCTS.iter().any(|p| product.contains(p)) {
                names.insert(link.file_name().to_string_lossy().into_owned());
                macs.insert(read(&link.path().join("address")).to_uppercase());
            }
        }
    }
    (names, macs)
}

/// The band an access point's frequency is in.
#[must_use]
pub fn band(freq_mhz: i64) -> &'static str {
    if freq_mhz == 0 {
        ""
    } else if freq_mhz < BAND_24_LIMIT {
        "2.4 GHz"
    } else if freq_mhz < BAND_5_LIMIT {
        "5 GHz"
    } else {
        "6 GHz"
    }
}

/// networkmanager-dmenu's security text: "WPA2", "WPA1 WPA2", "WPA3", "802.1X", "WEP", or "--" for open.
#[must_use]
pub fn security(point: &AccessPoint) -> String {
    let (flags, wpa, rsn) = (point.flags, point.wpa_flags, point.rsn_flags);
    let mut text = String::new();
    if flags & nm::AP_FLAGS_PRIVACY != 0 && wpa == 0 && rsn == 0 {
        " WEP".clone_into(&mut text);
    }
    if wpa != 0 {
        " WPA1".clone_into(&mut text);
    }
    if rsn & nm::SEC_KEY_MGMT_PSK != 0 {
        text.push_str(" WPA2");
    }
    if rsn & nm::SEC_KEY_MGMT_SAE != 0 {
        text.push_str(" WPA3");
    }
    if (wpa | rsn) & nm::SEC_KEY_MGMT_802_1X != 0 {
        text.push_str(" 802.1X");
    }
    if (wpa | rsn) & nm::SEC_KEY_MGMT_OWE != 0 {
        text.push_str(" OWE");
    }
    let text = text.trim_start();
    if text.is_empty() { "--".to_owned() } else { text.to_owned() }
}

/// A local date as "2026-11-20" (`strftime('%Y-%m-%d', localtime(stamp))`).
fn local_date(stamp: i64) -> String {
    glib::DateTime::from_unix_local(stamp)
        .ok()
        .and_then(|d| d.format("%Y-%m-%d").ok())
        .map_or_default(|s| s.to_string())
}

/// A name per profile, unique in the list (duplicates say when they were last used, then their UUID start).
#[must_use]
pub fn unique_names(connections: &[Profile]) -> Vec<String> {
    let count = |id: &str| connections.iter().filter(|c| c.id() == id).count();
    let mut quals: Vec<Vec<String>> = connections
        .iter()
        .map(|c| {
            if count(&c.id()) == 1 {
                return Vec::new();
            }
            let stamp = c.timestamp();
            vec![if stamp != 0 { format!("last used {}", local_date(stamp)) } else { "never used".to_owned() }]
        })
        .collect();
    let snapshot = quals.clone();
    for (index, connection) in connections.iter().enumerate() {
        let duplicates = connections
            .iter()
            .zip(&snapshot)
            .filter(|(other, qual)| other.id() == connection.id() && **qual == snapshot[index])
            .count();
        if !snapshot[index].is_empty() && duplicates > 1 {
            quals[index].push(connection.uuid().chars().take(8).collect());
        }
    }
    connections
        .iter()
        .zip(quals)
        .map(|(c, q)| if q.is_empty() { c.id() } else { format!("{} ({})", c.id(), q.join(", ")) })
        .collect()
}

/// Whether a Wi-Fi profile is for `adapter` (its MAC, its interface name, or any adapter).
#[must_use]
pub fn matches_adapter(connection: &Profile, adapter: &Device) -> bool {
    if let Some(mac) = connection.wireless_mac() {
        return mac == adapter.permanent_hw_address;
    }
    if let Some(interface) = connection.interface_name() {
        return interface == adapter.interface;
    }
    true
}

/// Whether a profile is a hotspot this machine offers.
#[must_use]
pub fn is_hotspot(connection: &Profile) -> bool {
    connection.has_wireless() && connection.wireless_mode().as_deref() == Some("ap")
}

/// The access points to list for an adapter, the one in use and its active connection.
pub struct Networks {
    /// Strongest first, one per network name.
    pub points: Vec<AccessPoint>,
    /// The one in use.
    pub active: Option<AccessPoint>,
    /// Its active connection.
    pub active_connection: Option<Active>,
}

/// networkmanager-dmenu's list: strongest first, one per network name, the active one kept, hotspots left out.
#[must_use]
pub fn access_points(client: &Nm, adapter: &Device, active: &[Active], connections: &[Profile]) -> Networks {
    let mut active_point = adapter.active_access_point.as_deref().and_then(|p| client.access_point(p));
    let mut every: Vec<AccessPoint> = adapter.access_points.iter().filter_map(|p| client.access_point(p)).collect();
    every.sort_by_key(|p| std::cmp::Reverse(p.strength)); // sorted(..., reverse=True) keeps equals in order
    if adapter.mode == nm::MODE_AP {
        // the adapter is a hotspot: it is not in the list
        if let Some(point) = &active_point
            && let Some(index) = every.iter().position(|p| p.path == point.path)
        {
            every.remove(index);
        }
        active_point = None;
    }
    let current: Vec<&Profile> = connections
        .iter()
        .filter(|c| c.has_wireless() && c.wireless_mode().as_deref() != Some("ap") && matches_adapter(c, adapter))
        .collect();
    let (mut active_connection, mut active_name) = (None, None);
    if let Some(point) = &active_point {
        let matching: Vec<&str> =
            current.iter().filter(|c| nm::connection_valid(point, c)).map(|c| c.path.as_str()).collect();
        active_connection = active.iter().find(|a| matching.contains(&a.connection.as_str())).cloned();
        active_name = Some(point.name());
    }
    let (mut points, mut names): (Vec<AccessPoint>, Vec<String>) = (Vec::new(), Vec::new());
    for point in every {
        let name = point.name();
        let is_active = active_point.as_ref().is_some_and(|a| a.path == point.path);
        if !is_active && Some(&name) == active_name.as_ref() {
            continue; // the same network as the one in use, through another access point
        }
        if !names.contains(&name) {
            names.push(name);
            points.push(point);
        }
    }
    Networks { points, active: active_point, active_connection }
}

/// An action row: its sort order, label and action.
struct Other {
    order: f64,
    label: String,
    action: Action,
}

/// Starts a program in a scope of its own.
pub type Spawn = Rc<dyn Fn(&[String])>;

/// Runs a privileged helper command for the ad blocker off the GTK main thread.
pub type AdblockRunner = Arc<dyn Fn(&[String]) -> Result<(i32, String), String> + Send + Sync>;

/// What a chosen profile does in a follow-up flyout.
type Then = Rc<dyn Fn(&NetworkFlyout, &Profile)>;

/// What the flyout reaches outside NetworkManager: pages, programs (started or looked for), the machine's links.
#[derive(Clone)]
pub struct Desktop {
    /// Open a page or file with its default program.
    pub open_target: Rc<dyn Fn(&str)>,
    /// Start a program in a scope of its own.
    pub spawn: Spawn,
    /// The machine's internal links (names, MACs).
    pub internal: (HashSet<String>, HashSet<String>),
    /// Whether a program is installed.
    pub installed: Rc<dyn Fn(&str) -> bool>,
    /// Where the ad blocker's status files live (`/` in production, a temp folder in tests).
    pub adblock_files: adblock::Files,
    /// Runs `neodesk-helper` for the ad blocker (`helper::run_status` in production, a recorder in tests).
    pub adblock_run: AdblockRunner,
}

fn installed(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&path).any(|dir| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            open_target: Rc::new(|target| {
                let mut run = |argv: &[String]| neodesk_core::launching::spawn_here(argv);
                if let Err(err) = neodesk_core::launching::open_target(target, &mut run) {
                    log::warn(&format!("{target} could not be opened: {err}"));
                    neodesk_core::launching::tell_not_opened_in_background(err);
                }
            }),
            spawn: Rc::new(|argv| {
                if let Err(err) = neodesk_core::launching::spawn_here(argv) {
                    log::warn(&format!("{} could not be started: {err}", argv.join(" ")));
                }
            }),
            internal: internal_links(Path::new(SYS_NET)),
            installed: Rc::new(installed),
            adblock_files: adblock::Files::default(),
            adblock_run: Arc::new(neodesk_core::helper::run_status),
        }
    }
}

struct Inner {
    client: Rc<Nm>,
    anchor: Option<Anchor>,
    notify: Notifier,
    desktop: Desktop,
    menu: RefCell<Option<Menu>>,
    follow_up: RefCell<Option<Menu>>,
    overlay: RefCell<Option<Flyout>>,
    again: RefCell<Option<NetworkFlyout>>,
    selected_interface: RefCell<String>,
    monitor_caps: RefCell<HashMap<String, bool>>,
    ap_caps: RefCell<HashMap<String, bool>>,
    listener: Cell<Option<u64>>,
    adblock_watch: RefCell<Vec<gio::FileMonitor>>,
    rescan_timer: RefCell<Option<glib::SourceId>>,
    rescan_cancelled: Cell<bool>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(source) = self.rescan_timer.borrow_mut().take() {
            source.remove();
        }
        if let Some(key) = self.listener.take() {
            self.client.unlisten(key);
        }
    }
}

/// The Wi-Fi and VPN flyout, following NetworkManager while it is open.
#[derive(Clone)]
pub struct NetworkFlyout(Rc<Inner>);

impl NetworkFlyout {
    /// The flyout for `client`'s connections, hanging from `anchor`.
    #[must_use]
    pub fn new(client: Rc<Nm>, anchor: Option<Anchor>, notify: Notifier, desktop: Option<Desktop>) -> Self {
        let default_iface = configured_default_interface();
        let initial_iface = client.preferred_wifi_adapter(&default_iface).map_or(default_iface, |d| d.interface);
        let flyout = Self(Rc::new(Inner {
            client,
            anchor: anchor.clone(),
            notify,
            desktop: desktop.unwrap_or_default(),
            menu: RefCell::new(None),
            follow_up: RefCell::new(None),
            overlay: RefCell::new(None),
            again: RefCell::new(None),
            selected_interface: RefCell::new(initial_iface),
            monitor_caps: RefCell::new(HashMap::new()),
            ap_caps: RefCell::new(HashMap::new()),
            listener: Cell::new(None),
            adblock_watch: RefCell::new(Vec::new()),
            rescan_timer: RefCell::new(None),
            rescan_cancelled: Cell::new(false),
        }));
        let mut spec = MenuSpec::new(TITLE, PLACEHOLDER, &COLUMNS, flyout.build());
        let weak_toggle = flyout.weak();
        let has_wifi = !flyout.0.client.wifi_adapters().is_empty();
        spec.header_toggle = Some(HeaderToggle {
            label: "Wi-Fi".to_owned(),
            active: flyout.0.client.manager_flag("WirelessEnabled"),
            sensitive: has_wifi,
            on_toggle: Rc::new(move |on| {
                if let Some(inner) = weak_toggle.upgrade() {
                    NetworkFlyout(inner).set_wifi(on);
                }
            }),
        });
        spec.settings_page = Some("network");
        spec.bottom_widget = Some(flyout.build_bottom_sections());
        let menu = Menu::new(NAME, anchor, spec);
        let weak = Rc::downgrade(&flyout.0);
        menu.flyout().on_close(Rc::new(move |action| {
            if let Some(inner) = weak.upgrade()
                && let Some(key) = inner.listener.take()
            {
                inner.client.unlisten(key);
            }
            if let Some(action) = action {
                action();
            }
        }));
        flyout.0.menu.replace(Some(menu));
        flyout
    }

    fn current_adapter(&self) -> Option<Device> {
        let chosen = self.0.selected_interface.borrow().clone();
        self.0.client.preferred_wifi_adapter(&chosen)
    }

    fn supports_monitor(&self, iface: &str) -> bool {
        if let Some(&cached) = self.0.monitor_caps.borrow().get(iface) {
            return cached;
        }
        let supported = wifi_supports_monitor(Path::new(SYS_NET), iface);
        self.0.monitor_caps.borrow_mut().insert(iface.to_owned(), supported);
        supported
    }

    /// Auto-detect whether `iface` supports Wi-Fi Access Point (Hotspot) mode via `iw phy`.
    fn supports_ap(&self, iface: &str) -> bool {
        if let Some(&cached) = self.0.ap_caps.borrow().get(iface) {
            return cached;
        }
        let phy_file = Path::new(SYS_NET).join(iface).join("phy80211").join("name");
        let supported = if phy_file.is_file() { wifi_supports_ap(Path::new(SYS_NET), iface) } else { true };
        self.0.ap_caps.borrow_mut().insert(iface.to_owned(), supported);
        supported
    }

    fn hotspot_store_path() -> std::path::PathBuf {
        let env: HashMap<String, String> = std::env::vars().collect();
        let dirs = neodesk_core::paths::resolve_from(&env);
        match dirs {
            Ok(d) => neodesk_core::hotspot::HotspotProfileStore::path(&d),
            Err(_) => std::path::PathBuf::from("/tmp/neodesk-hotspot-profiles.toml"),
        }
    }

    fn hotspot_zone_for(access_level: &str) -> &'static str {
        let has = |z: &str| {
            Path::new("/usr/lib/firewalld/zones").join(format!("{z}.xml")).is_file()
                || Path::new("/etc/firewalld/zones").join(format!("{z}.xml")).is_file()
        };
        match access_level {
            "trusted" => "trusted",
            "lan" => {
                if has("neodesk-shared-lan") {
                    "neodesk-shared-lan"
                } else {
                    "home"
                }
            }
            _ => {
                if has("neodesk-shared-isolated") {
                    "neodesk-shared-isolated"
                } else {
                    "nm-shared"
                }
            }
        }
    }

    fn apply_hotspot_limits(iface: &str, down_mbps: u32, up_mbps: u32) {
        if iface.is_empty() || !Path::new(HELPER).is_file() {
            return;
        }
        // Avoid triggering an unnecessary Polkit prompt for `0 0` clear when no `tc` rate limit
        // qdisc is currently attached to `iface`.
        if down_mbps == 0 && up_mbps == 0 {
            let has_limit = std::process::Command::new("/usr/bin/tc")
                .args(["qdisc", "show", "dev", iface])
                .output()
                .is_ok_and(|o| {
                    let s = String::from_utf8_lossy(&o.stdout);
                    s.contains("qdisc tbf ") || s.contains("qdisc ingress ")
                });
            if !has_limit {
                return;
            }
        }
        let iface = iface.to_owned();
        let down = down_mbps.to_string();
        let up = up_mbps.to_string();
        std::thread::spawn(move || {
            match std::process::Command::new(PKEXEC).args([HELPER, "hotspot-limits", &iface, &down, &up]).status() {
                Ok(s) if s.success() => {}
                Ok(s) => log::warn(&format!("hotspot-limits exited with status {:?}", s.code())),
                Err(err) => log::warn(&format!("failed to run hotspot-limits helper: {err}")),
            }
        });
    }

    fn open_hotspot_settings(&self) {
        if let Some(menu) = self.menu() {
            let spawn = Rc::clone(&self.0.desktop.spawn);
            menu.flyout().close(Some(Rc::new(move || {
                spawn(&["neodesk".to_owned(), "settings".to_owned(), "network".to_owned()]);
            })));
        } else {
            (self.0.desktop.spawn)(&["neodesk".to_owned(), "settings".to_owned(), "network".to_owned()]);
        }
    }

    /// Whether this flyout renders the native inline `HOTSPOT` section (requires Wi-Fi on and real AP hardware).
    fn has_inline_hotspot(&self) -> bool {
        let wifi_on = self.0.client.manager_flag("WirelessEnabled");
        let Some(adapter) = self.current_adapter() else { return false };
        let phy_file = Path::new(SYS_NET).join(&adapter.interface).join("phy80211").join("name");
        wifi_on && phy_file.is_file() && self.supports_ap(&adapter.interface)
    }

    /// Native `HOTSPOT` section integrated seamlessly into the Network flyout whenever an AP-capable Wi-Fi
    /// adapter is detected. Uses the exact `.section` heading, hairline divider, `10 px` horizontal inset,
    /// and vertically centered row alignment shared by all other flyout sections — collapsing to a single
    /// toggle row when off and smoothly revealing aligned form controls only when turned on.
    #[allow(clippy::too_many_lines)]
    fn build_quick_hotspot_widget(&self) -> Option<gtk4::Widget> {
        if !self.has_inline_hotspot() {
            return None;
        }
        let adapter = self.current_adapter()?;
        let store_path = Self::hotspot_store_path();
        let store = Rc::new(RefCell::new(neodesk_core::hotspot::HotspotProfileStore::load_or_default(&store_path)));
        let active_hs = self.0.client.active_hotspot();
        let is_active = active_hs.is_some();

        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 2);

        let heading = gtk4::Label::builder().label("HOTSPOT").xalign(0.0).build();
        heading.add_css_class("section");
        section.append(&heading);

        let header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .valign(gtk4::Align::Center)
            .build();
        header.add_css_class("hotspot-row");
        let title =
            gtk4::Label::builder().label("Wi-Fi Hotspot").xalign(0.0).hexpand(true).valign(gtk4::Align::Center).build();
        title.add_css_class("control-label");
        let status_lbl = gtk4::Label::builder()
            .label(if is_active { "On" } else { "Off" })
            .xalign(1.0)
            .valign(gtk4::Align::Center)
            .build();
        status_lbl.add_css_class("control-value");

        let toggle_sw = gtk4::Switch::builder().active(is_active).valign(gtk4::Align::Center).build();
        toggle_sw.update_property(&[gtk4::accessible::Property::Label("Wi-Fi Hotspot")]);

        header.append(&title);
        header.append(&status_lbl);
        header.append(&toggle_sw);
        section.append(&header);

        let details = gtk4::Grid::builder()
            .column_spacing(12)
            .row_spacing(8)
            .margin_top(4)
            .margin_bottom(2)
            .margin_start(10)
            .margin_end(10)
            .build();

        let prof_label = gtk4::Label::builder().label("Profile").xalign(0.0).valign(gtk4::Align::Center).build();
        prof_label.add_css_class("info-label");
        let prof_controls = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .build();
        let profile_names: Vec<String> = store.borrow().profiles.iter().map(|p| p.name.clone()).collect();
        let profile_refs: Vec<&str> = profile_names.iter().map(String::as_str).collect();
        let profile_dd = gtk4::DropDown::from_strings(&profile_refs);
        profile_dd.set_hexpand(true);
        profile_dd.set_valign(gtk4::Align::Center);
        neodesk_core::a11y::label_dropdown_with(&profile_dd, &prof_label, None);
        let initial_idx =
            store.borrow().profiles.iter().position(|p| p.id == store.borrow().active_profile_id).unwrap_or(0);
        profile_dd.set_selected(u32::try_from(initial_idx).unwrap_or(0));
        prof_controls.append(&profile_dd);

        let gear_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        gear_btn.add_css_class("icon-button");
        gear_btn.set_valign(gtk4::Align::Center);
        gear_btn.set_tooltip_text(Some("Advanced hotspot & profile settings"));
        gear_btn.update_property(&[gtk4::accessible::Property::Label("Advanced hotspot settings")]);
        {
            let flyout = self.clone();
            gear_btn.connect_clicked(move |_| flyout.open_hotspot_settings());
        }
        prof_controls.append(&gear_btn);
        details.attach(&prof_label, 0, 0, 1, 1);
        details.attach(&prof_controls, 1, 0, 1, 1);

        let active_prof = store.borrow().active().clone();
        let name_label = gtk4::Label::builder().label("Network").xalign(0.0).valign(gtk4::Align::Center).build();
        name_label.add_css_class("info-label");
        let ssid_entry = gtk4::Entry::builder()
            .text(&active_prof.ssid)
            .placeholder_text("Hotspot name")
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .build();
        ssid_entry.update_property(&[gtk4::accessible::Property::Label("Hotspot network name")]);
        details.attach(&name_label, 0, 1, 1, 1);
        details.attach(&ssid_entry, 1, 1, 1, 1);

        let pw_label = gtk4::Label::builder().label("Password").xalign(0.0).valign(gtk4::Align::Center).build();
        pw_label.add_css_class("info-label");
        let pw_entry =
            gtk4::PasswordEntry::builder().show_peek_icon(true).hexpand(true).valign(gtk4::Align::Center).build();
        pw_entry.set_text(&active_prof.passphrase);
        pw_entry.set_placeholder_text(Some(if active_prof.security == "open" {
            "Open (no password)"
        } else {
            "Auto-generated if blank"
        }));
        pw_entry.set_sensitive(active_prof.security != "open");
        pw_entry.update_property(&[gtk4::accessible::Property::Label("Hotspot password")]);
        details.attach(&pw_label, 0, 2, 1, 1);
        details.attach(&pw_entry, 1, 2, 1, 1);

        let action_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .margin_top(2)
            .build();
        let summary_lbl = gtk4::Label::builder()
            .label(active_prof.summary())
            .xalign(0.0)
            .hexpand(true)
            .valign(gtk4::Align::Center)
            .wrap(true)
            .build();
        summary_lbl.add_css_class("setting-detail");
        let apply_btn = gtk4::Button::with_label("Apply");
        apply_btn.add_css_class("pill");
        apply_btn.add_css_class("primary");
        apply_btn.set_valign(gtk4::Align::Center);
        apply_btn.set_tooltip_text(Some("Apply profile, name, or password and show QR code"));
        action_row.append(&summary_lbl);
        action_row.append(&apply_btn);
        details.attach(&action_row, 0, 3, 2, 1);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .transition_duration(150)
            .reveal_child(is_active)
            .child(&details)
            .build();
        revealer.connect_child_revealed_notify(|rev| {
            if rev.is_child_revealed() {
                let rev = rev.clone();
                glib::idle_add_local_once(move || {
                    if let Some(sw) =
                        rev.ancestor(gtk4::ScrolledWindow::static_type()).and_downcast::<gtk4::ScrolledWindow>()
                    {
                        let vadj = sw.vadjustment();
                        vadj.set_value((vadj.upper() - vadj.page_size()).max(0.0));
                    }
                });
            }
        });
        section.append(&revealer);

        {
            let store_sel = Rc::clone(&store);
            let ssid_sel = ssid_entry.clone();
            let pw_sel = pw_entry.clone();
            let sum_sel = summary_lbl.clone();
            let path_sel = store_path.clone();
            profile_dd.connect_selected_notify(move |dd| {
                let idx = usize::try_from(dd.selected()).unwrap_or(0);
                let mut st = store_sel.borrow_mut();
                if let Some(p) = st.profiles.get(idx).cloned() {
                    st.active_profile_id.clone_from(&p.id);
                    let _ = st.save(&path_sel);
                    ssid_sel.set_text(&p.ssid);
                    pw_sel.set_text(&p.passphrase);
                    pw_sel.set_sensitive(p.security != "open");
                    pw_sel.set_placeholder_text(Some(if p.security == "open" {
                        "Open (no password)"
                    } else {
                        "Auto-generated if blank"
                    }));
                    sum_sel.set_label(&p.summary());
                }
            });
        }

        let start_hotspot: Rc<dyn Fn(bool)> = {
            let flyout = self.clone();
            let store_act = Rc::clone(&store);
            let path_act = store_path;
            let dd_act = profile_dd;
            let ssid_act = ssid_entry;
            let pw_act = pw_entry;
            let sw_act = toggle_sw.clone();
            let rev_act = revealer.clone();
            let status_act = status_lbl.clone();
            let apply_act = apply_btn.clone();
            let dev_path = adapter.path;
            let iface = adapter.interface.clone();
            Rc::new(move |open_qr_card: bool| {
                let idx = usize::try_from(dd_act.selected()).unwrap_or(0);
                let mut profile = {
                    let st = store_act.borrow();
                    st.profiles.get(idx).cloned().unwrap_or_else(|| st.active().clone())
                };
                let typed_ssid = ssid_act.text().trim().to_owned();
                if !typed_ssid.is_empty() {
                    profile.ssid = typed_ssid;
                }
                let typed_pw = pw_act.text().to_string();
                let effective_pw = if profile.security == "open" {
                    String::new()
                } else if typed_pw.is_empty() {
                    nm::default_hotspot_passphrase()
                } else {
                    typed_pw.clone()
                };
                if profile.security != "open" {
                    profile.passphrase.clone_from(&typed_pw);
                }
                if let Err(err) = profile.validate() {
                    flyout.say("Hotspot settings invalid", &err, true);
                    return;
                }
                {
                    let mut st = store_act.borrow_mut();
                    let _ = st.upsert(profile.clone());
                    let _ = st.save(&path_act);
                }
                let zone = Self::hotspot_zone_for(&profile.access_level);
                sw_act.set_sensitive(false);
                apply_act.set_sensitive(false);
                status_act.set_label("Starting…");
                let flyout = flyout.clone();
                let dev_path = dev_path.clone();
                let iface = iface.clone();
                let sw_done = sw_act.clone();
                let rev_done = rev_act.clone();
                let status_done = status_act.clone();
                let apply_done = apply_act.clone();
                dbus::spawn(async move {
                    match flyout
                        .0
                        .client
                        .start_hotspot_profile(&profile, &effective_pw, &dev_path, Some(&iface), zone)
                        .await
                    {
                        Ok(_) => {
                            Self::apply_hotspot_limits(&iface, profile.download_mbps, profile.upload_mbps);
                            sw_done.set_sensitive(true);
                            apply_done.set_sensitive(true);
                            status_done.set_label("On");
                            flyout.say(
                                &format!("{} Hotspot started", profile.name),
                                &format!("{} · {}", profile.ssid, profile.summary()),
                                false,
                            );
                            if open_qr_card {
                                flyout.open_hotspot_active_card(&profile.ssid, &effective_pw);
                            }
                        }
                        Err(err) => {
                            sw_done.set_sensitive(true);
                            apply_done.set_sensitive(true);
                            sw_done.set_active(false);
                            rev_done.set_reveal_child(false);
                            status_done.set_label("Off");
                            flyout.say("Could not start hotspot", &err.message, true);
                        }
                    }
                });
            })
        };

        {
            let start = Rc::clone(&start_hotspot);
            apply_btn.connect_clicked(move |_| start(true));
        }

        {
            let flyout = self.clone();
            let rev_sw = revealer;
            let status_sw = status_lbl;
            let start = start_hotspot;
            let iface = adapter.interface;
            toggle_sw.connect_state_set(move |sw, active| {
                rev_sw.set_reveal_child(active);
                if active {
                    if flyout.0.client.active_hotspot().is_none() {
                        start(false);
                    } else {
                        status_sw.set_label("On");
                    }
                } else {
                    status_sw.set_label("Off");
                    if flyout.0.client.active_hotspot().is_some() {
                        sw.set_sensitive(false);
                        let flyout = flyout.clone();
                        let iface = iface.clone();
                        let sw_done = sw.clone();
                        dbus::spawn(async move {
                            let _ = flyout.0.client.stop_hotspot().await;
                            Self::apply_hotspot_limits(&iface, 0, 0);
                            sw_done.set_sensitive(true);
                            flyout.say("Wi-Fi Hotspot stopped", "", false);
                        });
                    }
                }
                glib::Propagation::Proceed
            });
        }

        Some(section.upcast())
    }

    /// Bottom controls pinned below the network list: Wi-Fi Hotspot (when an AP-capable Wi-Fi
    /// adapter is available) and the system-wide Ad blocker switch (`#344`).
    fn build_bottom_sections(&self) -> gtk4::Widget {
        let container = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        if let Some(hotspot) = self.build_quick_hotspot_widget() {
            container.append(&hotspot);
        }
        container.append(&self.build_adblock_widget());
        container.upcast()
    }

    /// Native `AD BLOCKER` section pinned next to Wi-Fi Hotspot in the Network flyout (`#344`).
    ///
    /// Reads the current on/off state synchronously from files, runs the helper switch off the GTK
    /// main thread via [`gio::spawn_blocking`], and updates the switch's visual state only once
    /// the switch finishes. It also follows a change made elsewhere (Settings) while the flyout is open.
    fn build_adblock_widget(&self) -> gtk4::Widget {
        let is_on = self.0.desktop.adblock_files.status().on;
        let section = gtk4::Box::new(gtk4::Orientation::Vertical, 2);

        let heading = gtk4::Label::builder().label("AD BLOCKER").xalign(0.0).build();
        heading.add_css_class("section");
        section.append(&heading);

        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .valign(gtk4::Align::Center)
            .build();
        row.add_css_class("hotspot-row");

        let title =
            gtk4::Label::builder().label("Ad blocker").xalign(0.0).hexpand(true).valign(gtk4::Align::Center).build();
        title.add_css_class("control-label");

        let status_lbl = gtk4::Label::builder()
            .label(if is_on { "On" } else { "Off" })
            .xalign(1.0)
            .valign(gtk4::Align::Center)
            .build();
        status_lbl.add_css_class("control-value");

        let toggle_sw = gtk4::Switch::builder().active(is_on).state(is_on).valign(gtk4::Align::Center).build();
        toggle_sw.update_property(&[gtk4::accessible::Property::Label("Ad blocker")]);

        row.append(&title);
        row.append(&status_lbl);
        row.append(&toggle_sw);
        section.append(&row);

        let updating = Rc::new(Cell::new(false));
        let show = {
            let (updating, status) = (Rc::clone(&updating), status_lbl.clone());
            move |sw: &gtk4::Switch, on: bool| {
                updating.set(true);
                sw.set_state(on);
                sw.set_active(on);
                updating.set(false);
                status.set_label(if on { "On" } else { "Off" });
            }
        };
        let (files, following, weak_sw) = (self.0.desktop.adblock_files.clone(), show.clone(), toggle_sw.downgrade());
        self.0.adblock_watch.replace(self.0.desktop.adblock_files.watch(move || {
            // While it is being switched from here, the end of that shows the state.
            if let Some(sw) = weak_sw.upgrade().filter(gtk4::Switch::is_sensitive) {
                following(&sw, files.status().on);
            }
        }));

        let weak = self.weak();
        let status_sw = status_lbl;
        toggle_sw.connect_state_set(move |sw, desired| {
            if updating.get() {
                return glib::Propagation::Proceed;
            }
            let Some(inner) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let flyout = NetworkFlyout(inner);
            sw.set_sensitive(false);
            status_sw.set_label(if desired { "Turning on…" } else { "Turning off…" });
            let sw_done = sw.clone();
            let show = show.clone();
            let files = flyout.0.desktop.adblock_files.clone();
            let runner = Arc::clone(&flyout.0.desktop.adblock_run);
            dbus::spawn(async move {
                let res = gio::spawn_blocking(move || {
                    let result = adblock::switch(desired, runner.as_ref());
                    let actual = files.status().on;
                    (result, actual)
                })
                .await;
                let (actual, error_msg) = match res {
                    Ok((Ok(()), actual)) => (actual, None),
                    Ok((Err(err), actual)) => (actual, Some(err.0)),
                    Err(_) => (
                        flyout.0.desktop.adblock_files.status().on,
                        Some("Ad blocker switch did not finish".to_owned()),
                    ),
                };
                show(&sw_done, actual);
                sw_done.set_sensitive(true);
                // The switch shows that it worked; a notification would only cover the flyout.
                if let Some(msg) = error_msg {
                    flyout.say("Ad blocker", &msg, true);
                }
            });
            glib::Propagation::Stop
        });

        section.upcast()
    }

    /// The menu.
    #[must_use]
    pub fn menu(&self) -> Option<Menu> {
        self.0.menu.borrow().clone()
    }

    /// Which profile, which one to forget, are you sure, or the networks again after a rescan.
    #[must_use]
    pub fn follow_up(&self) -> Option<Menu> {
        self.0.follow_up.borrow().clone()
    }

    /// Every menu this flyout (and any reopened rescan chain) owns.
    #[must_use]
    pub fn menus(&self) -> Vec<Menu> {
        let mut menus: Vec<Menu> = self.menu().into_iter().collect();
        if let Some(again) = self.0.again.borrow().clone() {
            menus.extend(again.menus());
        } else if let Some(follow_up) = self.follow_up() {
            menus.push(follow_up);
        }
        menus
    }

    /// Close this flyout, any follow-up or reopened rescan chain, and cancel any pending rescan reopen.
    pub fn close(&self) {
        self.0.rescan_cancelled.set(true);
        if let Some(source) = self.0.rescan_timer.borrow_mut().take() {
            source.remove();
        }
        if let Some(menu) = self.menu() {
            menu.close();
        }
        if let Some(follow_up) = self.follow_up() {
            follow_up.close();
        }
        if let Some(overlay) = self.0.overlay.borrow_mut().take() {
            overlay.close(None);
        }
        if let Some(again) = self.0.again.borrow().clone() {
            again.close();
        }
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    fn act(&self, run: impl Fn(&NetworkFlyout) + 'static) -> Action {
        let weak = self.weak();
        Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                run(&NetworkFlyout(inner));
            }
        })
    }

    // What it shows -------------------------------------------------------------------------------------------------

    fn is_internal(&self, connection: &Profile) -> bool {
        let (names, macs) = &self.0.desktop.internal;
        let mac = if connection.has_wired() {
            connection.wired_mac().unwrap_or_default().to_uppercase()
        } else {
            String::new()
        };
        connection.interface_name().is_some_and(|n| names.contains(&n)) || macs.contains(&mac)
    }

    /// The flyout's sections as NetworkManager is now.
    #[must_use]
    pub fn build(&self) -> Vec<Section> {
        let client = &self.0.client;
        let connections = client.connections();
        let active = client.active_connections();
        let active_uuids: HashSet<String> = active.iter().map(|a| a.uuid.clone()).collect();
        let mut sections = Vec::new();
        if let Some(adapters_section) = self.adapters_section(&active) {
            sections.push(adapters_section);
        }
        sections.push(self.networks(&connections, &active));
        let mut vpn = Section::new("VPN", None);
        let vpns: Vec<Profile> = connections.iter().filter(|c| c.is_type(VPN_SETTING)).cloned().collect();
        let wireguards: Vec<Profile> = connections.iter().filter(|c| c.is_type(WIREGUARD_SETTING)).cloned().collect();
        for group in [&vpns, &wireguards] {
            for (connection, name) in group.iter().zip(unique_names(group)) {
                let on = active_uuids.contains(&connection.uuid());
                let detail = connection.vpn_service().map_or_default(|service| {
                    let short = service.rsplit('.').next().unwrap_or("").to_owned();
                    VPN_TYPES.iter().find(|(k, _)| *k == short).map_or(short, |(_, v)| (*v).to_owned())
                });
                let row = cells(&[
                    ("name", &name),
                    ("detail", if detail.is_empty() { "WireGuard" } else { &detail }),
                    ("signal", if on { "Connected" } else { "" }),
                ]);
                vpn.items.push(Item::new(row, Some(self.toggle_profile(connection, &active))).active(on));
            }
        }
        let others = self.others(&connections, &active);
        if vpn.items.is_empty() {
            let settings =
                others.iter().find(|o| o.label.starts_with("Network settings")).map(|o| Rc::clone(&o.action));
            vpn.items.push(Item::new(label("No VPN profiles yet: add or import one…"), settings));
        }
        sections.push(vpn);
        let wired_profiles: Vec<Profile> =
            connections.iter().filter(|c| c.is_type(WIRED_SETTING) && !self.is_internal(c)).cloned().collect();
        if !wired_profiles.is_empty() {
            let mut wired = Section::new("WIRED", None);
            for (connection, name) in wired_profiles.iter().zip(unique_names(&wired_profiles)) {
                let on = active_uuids.contains(&connection.uuid());
                let row =
                    cells(&[("name", &name), ("detail", "Ethernet"), ("signal", if on { "Connected" } else { "" })]);
                wired.items.push(Item::new(row, Some(self.toggle_profile(connection, &active))).active(on));
            }
            sections.push(wired);
        }
        let actions = others.into_iter().map(|o| Item::new(label(&o.label), Some(o.action))).collect();
        sections.push(Section { title: "ACTIONS".into(), headers: None, items: actions });
        sections
    }

    fn adapters_section(&self, active: &[Active]) -> Option<Section> {
        let adapters = self.0.client.wifi_adapters();
        if adapters.len() <= 1 {
            return None;
        }
        let selected = self.current_adapter().map_or_default(|d| d.interface);
        let default_iface = configured_default_interface();
        let mut section = Section::new("WI-FI INTERFACES", None);
        for adapter in adapters {
            let iface = adapter.interface.clone();
            let is_selected = iface == selected;
            let connected = adapter
                .active_access_point
                .as_deref()
                .and_then(|ap| self.0.client.access_point(ap))
                .map(|ap| ap.name())
                .filter(|n| !n.is_empty())
                .or_else(|| active.iter().find(|a| a.devices.iter().any(|d| d == &adapter.path)).map(|a| a.id.clone()));
            let detail = if wifi_is_monitor(Path::new(SYS_NET), &iface) {
                "Monitor mode".to_owned()
            } else if let Some(ssid) = connected {
                format!("Connected to {ssid}")
            } else {
                "Disconnected".to_owned()
            };
            let tag = if !default_iface.is_empty() && iface == default_iface { "Default" } else { "" };
            let row = cells(&[("name", &iface), ("detail", &detail), ("signal", tag)]);
            let pick = iface.clone();
            let action = self.act(move |f| {
                f.0.selected_interface.replace(pick.clone());
                if let Err(err) = save_default_interface(&pick) {
                    f.say("Could not save default Wi-Fi interface", &err, true);
                } else {
                    f.say(&format!("Default Wi-Fi interface set to {pick}"), "", false);
                }
                let again = NetworkFlyout::new(
                    Rc::clone(&f.0.client),
                    f.0.anchor.clone(),
                    f.0.notify.clone(),
                    Some(f.0.desktop.clone()),
                );
                f.0.follow_up.replace(again.menu());
                f.0.again.replace(Some(again.clone()));
                again.open();
            });
            section.items.push(Item::new(row, Some(action)).active(is_selected).key(&format!("iface-{iface}")));
        }
        Some(section)
    }

    fn networks(&self, connections: &[Profile], active: &[Active]) -> Section {
        let adapters = self.0.client.wifi_adapters();
        let multi = adapters.len() > 1;
        let current = self.current_adapter();
        let title = match (&current, multi) {
            (Some(adapter), true) => format!("WI-FI NETWORKS ({})", adapter.interface),
            _ => "WI-FI NETWORKS".to_owned(),
        };
        let mut section = Section::new(&title, None);
        let client = &self.0.client;
        let mut rows = Vec::new();
        if let Some(adapter) = current {
            let found = access_points(client, &adapter, active, connections);
            let bssid = found.active.as_ref().map_or_default(|p| p.bssid.clone());
            for point in &found.points {
                let ts = recent_timestamp(point, &adapter, connections);
                rows.push((point.bssid == bssid, ts, point.clone()));
            }
            // Active network first, then recently connected in-range networks (most recent first), then strongest signal.
            rows.sort_by_key(|(on, ts, point)| {
                (!*on, *ts == 0, std::cmp::Reverse(*ts), std::cmp::Reverse(point.strength))
            });
            for (on, _ts, point) in &rows {
                let name = point.name();
                let sec = security(point);
                let detail = network_detail(point.frequency, &sec);
                let row = cells(&[
                    ("name", if name.is_empty() { "(hidden network)" } else { &name }),
                    ("detail", &detail),
                    ("signal", &format!("{}%", point.strength)),
                ]);
                let action = if *on {
                    self.deactivate(found.active_connection.clone())
                } else {
                    self.join(point.clone(), adapter.clone(), connections.to_vec())
                };
                section.items.push(
                    Item::new(row, Some(action)).active(*on).meters(&[("signal", Some(point.strength))]).key(&name),
                );
            }
        }
        if rows.is_empty() {
            section.items.push(Item::new(label("No networks found (Wi-Fi off or out of range)"), None));
        }
        section
    }

    /// The ACTIONS rows, in wifi-menu's order.
    fn others(&self, connections: &[Profile], active: &[Active]) -> Vec<Other> {
        let client = &self.0.client;
        let wifi_on = client.manager_flag("WirelessEnabled");
        let networking_on = client.manager_flag("NetworkingEnabled");
        let modems = (self.0.desktop.installed)("ModemManager")
            && client.devices().iter().any(|d| d.device_type == nm::DEVICE_TYPE_MODEM);
        let mut others: Vec<Other> = self
            .unheaded_profiles(connections, active, modems)
            .into_iter()
            .map(|(label, action)| Other { order: OTHER_PROFILES, label, action })
            .collect();
        if !networking_on {
            // turning networking off would cut every connection, VPN included: not offered
            others.push(Other {
                order: 0.0,
                label: "Turn networking on".into(),
                action: self.act(NetworkFlyout::networking_on),
            });
        }
        if wifi_on {
            others.push(Other {
                order: 1.0,
                label: "Rescan Wi-Fi networks".into(),
                action: self.act(NetworkFlyout::rescan),
            });
            others.push(Other {
                order: 1.2,
                label: "Connect to hidden network…".into(),
                action: self.act(NetworkFlyout::open_hidden_connect),
            });
            others.push(Other {
                order: 2.0,
                label: "Network info, password & QR…".into(),
                action: self.act(NetworkFlyout::show_network_info),
            });
            if !self.has_inline_hotspot()
                && let Some(adapter) = self.current_adapter()
                && self.supports_ap(&adapter.interface)
            {
                let hotspot_label = if client.active_hotspot().is_some() {
                    "Wi-Fi Hotspot active (QR & stop)…"
                } else {
                    "Share Internet via Wi-Fi Hotspot…"
                };
                others.push(Other {
                    order: 2.2,
                    label: hotspot_label.into(),
                    action: self.act(NetworkFlyout::show_hotspot),
                });
            }
        } else if !active.is_empty() {
            others.push(Other {
                order: 2.0,
                label: "Network info & firewall profile…".into(),
                action: self.act(NetworkFlyout::show_network_info),
            });
        }
        if networking_on {
            others.push(Other {
                order: 2.5,
                label: "Run Internet speed test".into(),
                action: self.act(NetworkFlyout::open_speed_test_card),
            });
        }
        if let Some(adapter) = self.current_adapter()
            && self.supports_monitor(&adapter.interface)
        {
            let iface = adapter.interface;
            let in_monitor = wifi_is_monitor(Path::new(SYS_NET), &iface);
            let label_text = if in_monitor {
                format!("Disable monitor mode ({iface})")
            } else {
                format!("Enable monitor mode ({iface})")
            };
            others.push(Other {
                order: 5.5,
                label: label_text,
                action: self.act(move |f| f.toggle_monitor(&iface, !in_monitor)),
            });
        }
        let connectivity = client.connectivity();
        let no_internet = connectivity == nm::CONNECTIVITY_PORTAL || connectivity == nm::CONNECTIVITY_LIMITED;
        // NeoDesk's own captive-portal handling (it replaced captive-portal-helper, which wifi-menu still started)
        others.push(Other {
            order: if no_internet { PORTAL_FIRST } else { PORTAL_LATER },
            label: "Open Wi-Fi login page (hotel, airport, café)".into(),
            action: self.act(|f| (f.0.desktop.open_target)(PORTAL_PAGE)),
        });
        others.sort_by(|a, b| a.order.total_cmp(&b.order));
        others
    }

    /// Rows for profiles with no heading of their own, as networkmanager-dmenu named them ("name:LABEL").
    fn unheaded_profiles(&self, connections: &[Profile], active: &[Active], modems: bool) -> Vec<(String, Action)> {
        let of = |kind: &str| -> Vec<Profile> { connections.iter().filter(|c| c.is_type(kind)).cloned().collect() };
        let mut groups: Vec<(&str, Vec<Profile>)> = vec![("VLAN", of(VLAN_SETTING))];
        if modems {
            groups.push(("GSM", of(GSM_SETTING)));
        }
        groups.push(("Bluetooth", of(BLUETOOTH_SETTING)));
        let mut rows = Vec::new();
        for (label_text, group) in &groups {
            for (connection, name) in group.iter().zip(unique_names(group)) {
                rows.push((format!("{name}:{label_text}"), self.toggle_profile(connection, active)));
            }
        }
        if modems {
            let on = self.0.client.manager_flag("WwanEnabled");
            rows.push((format!("{} WWAN", if on { "Disable" } else { "Enable" }), self.act(move |f| f.set_wwan(!on))));
        }
        if !self.has_inline_hotspot() {
            let hotspots: Vec<Profile> = connections.iter().filter(|c| is_hotspot(c)).cloned().collect();
            for (connection, name) in hotspots.iter().zip(unique_names(&hotspots)) {
                let ssid = connection.wireless_ssid().map_or_default(|s| nm::ssid_to_utf8(&s));
                rows.push((format!("{name} '{ssid}':Hotspot"), self.toggle_profile(connection, active)));
            }
        }
        rows
    }

    // Opening and closing ---------------------------------------------------------------------------------------------

    /// Show it, and follow NetworkManager (networks found or lost, connections coming and going).
    pub fn open(&self) {
        let adapter = self.current_adapter().map(|a| a.path);
        let weak = self.weak();
        let key = self.0.client.listen(Rc::new(move |event| {
            let Some(inner) = weak.upgrade() else { return };
            let follows = match event {
                Event::Manager(props) => props.iter().any(|p| {
                    matches!(p.as_str(), "ActiveConnections" | "WirelessEnabled" | "NetworkingEnabled" | "Connectivity")
                }),
                Event::ConnectionAdded(_) | Event::ConnectionRemoved(_) => true,
                Event::AccessPoints(device) | Event::DeviceState(device, ..) => Some(device) == adapter.as_ref(),
                Event::Device(device, props) => {
                    Some(device) == adapter.as_ref() && props.iter().any(|p| p == "ActiveAccessPoint")
                }
                Event::AccessPoint(..) => false, // as the Python flyout: no row follows a signal
            };
            if follows {
                let flyout = NetworkFlyout(inner);
                if let Some(menu) = flyout.menu() {
                    let has_wifi = !flyout.0.client.wifi_adapters().is_empty();
                    menu.set_toggle(flyout.0.client.manager_flag("WirelessEnabled"), has_wifi);
                    menu.update(&flyout.build(), &[], None);
                }
            }
        }));
        self.0.listener.set(Some(key));
        if let Some(menu) = self.menu() {
            menu.open();
        }
    }

    /// Whether it still follows NetworkManager.
    #[must_use]
    pub fn following(&self) -> bool {
        self.0.listener.get().is_some()
    }

    // Actions ---------------------------------------------------------------------------------------------------------

    fn say(&self, summary: &str, body: &str, critical: bool) {
        self.0.notify.send(
            summary,
            body,
            Some(if critical { Urgency::Critical } else { Urgency::Low }),
            NOTIFY_TIMEOUT_MS,
        );
    }

    fn deactivate(&self, active: Option<Active>) -> Action {
        self.act(move |flyout| {
            let Some(active) = active.clone() else { return };
            let flyout = flyout.clone();
            dbus::spawn(async move {
                let name = active.id.clone();
                match flyout.0.client.deactivate(&active.path).await {
                    Err(err) => flyout.say(&format!("Problem deactivating {name}: {}", err.message), "", true),
                    Ok(()) => flyout.say(&format!("Deactivated {name}"), "", false),
                }
            });
        })
    }

    fn toggle_profile(&self, connection: &Profile, active: &[Active]) -> Action {
        if let Some(running) = active.iter().find(|a| a.uuid == connection.uuid()) {
            return self.deactivate(Some(running.clone()));
        }
        let connection = connection.clone();
        self.act(move |f| f.activate(&connection, None, None, &connection.id()))
    }

    fn activate(&self, connection: &Profile, adapter: Option<Device>, point: Option<String>, name: &str) {
        let (flyout, path, name) = (self.clone(), connection.path.clone(), name.to_owned());
        dbus::spawn(async move {
            let started =
                flyout.0.client.activate(&path, adapter.as_ref().map(|a| a.path.as_str()), point.as_deref()).await;
            match started {
                Err(err) => flyout.say(&format!("Problem activating {name}: {}", err.message), "", true),
                Ok(None) => flyout.say(&format!("Problem activating {name}"), "", true),
                Ok(Some(started)) => {
                    flyout.say(&format!("Connecting to {}", started.id), "", false);
                    flyout.watch_activation(&started, adapter);
                }
            }
        });
    }

    /// Say so when the device has not finished activating after 30 s, as networkmanager-dmenu did.
    fn watch_activation(&self, started: &Active, adapter: Option<Device>) {
        let client = &self.0.client;
        let device = adapter.map(|a| a.path).or_else(|| started.devices.first().cloned());
        let Some(device) = device.and_then(|d| client.device(&d)) else { return };
        if device.state == nm::DEVICE_STATE_ACTIVATED {
            return;
        }
        let key: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let (weak_client, path, watching, waiting, notify_flyout, notify_iface) = (
            Rc::downgrade(client),
            device.path.clone(),
            Rc::clone(&key),
            Rc::clone(&timer),
            self.clone(),
            device.interface.clone(),
        );
        key.set(Some(client.listen(Rc::new(move |event| {
            let Event::DeviceState(changed, new, old, _reason) = event else { return };
            if *changed != path {
                return;
            }
            let activated = *new == nm::DEVICE_STATE_ACTIVATED;
            let failed =
                *new == DEVICE_STATE_FAILED || (*new == DEVICE_STATE_DISCONNECTED && *old != DEVICE_STATE_DISCONNECTED);
            if activated || failed {
                if let Some(source) = waiting.borrow_mut().take() {
                    source.remove();
                }
                if let (Some(client), Some(key)) = (weak_client.upgrade(), watching.take()) {
                    client.unlisten(key);
                }
                if failed {
                    notify_flyout.say(
                        &format!("Could not connect on {notify_iface}"),
                        "Check the password or network availability",
                        true,
                    );
                }
            }
        }))));
        let (weak_client, flyout, interface, fired) =
            (Rc::downgrade(client), self.clone(), device.interface, Rc::clone(&timer));
        let source = glib::timeout_add_seconds_local_once(ACTIVATION_WAIT_S, move || {
            fired.borrow_mut().take();
            if let (Some(client), Some(key)) = (weak_client.upgrade(), key.take()) {
                client.unlisten(key);
            }
            flyout.say(
                &format!("{interface} did not finish activating"),
                &format!("Gave up waiting after {ACTIVATION_WAIT_S} seconds"),
                true,
            );
        });
        timer.replace(Some(source));
    }

    fn join(&self, point: AccessPoint, adapter: Device, connections: Vec<Profile>) -> Action {
        self.act(move |flyout| {
            if point.name().is_empty() {
                flyout.prompt_hidden_connect(&adapter, Some(&security(&point)));
                return;
            }
            let saved: Vec<Profile> = connections
                .iter()
                .filter(|c| c.has_wireless() && matches_adapter(c, &adapter) && nm::connection_valid(&point, c))
                .cloned()
                .collect();
            let path = point.path.clone();
            match saved.len() {
                1 => flyout.activate(&saved[0], Some(adapter.clone()), Some(path), &saved[0].id()),
                0 => flyout.new_network(&point, &adapter),
                _ => {
                    // the network was saved twice: ask which profile, as networkmanager-dmenu did
                    let (adapter, path) = (adapter.clone(), path.clone());
                    let then: Then = Rc::new(move |f: &NetworkFlyout, c: &Profile| {
                        f.activate(c, Some(adapter.clone()), Some(path.clone()), &c.id());
                    });
                    flyout.choose("Choose a connection", "CHOOSE CONNECTION", &saved, &then);
                }
            }
        })
    }

    fn open_hidden_connect(&self) {
        let Some(adapter) = self.current_adapter() else {
            self.say("No Wi-Fi adapter found", "", true);
            return;
        };
        self.prompt_hidden_connect(&adapter, None);
    }

    fn prompt_hidden_connect(&self, adapter: &Device, initial_sec: Option<&str>) {
        let adapters = self.0.client.wifi_adapters();
        let form = build_hidden_form(&adapters, &adapter.interface, initial_sec);
        let overlay = Flyout::new(&format!("{NAME}-hidden"), self.0.anchor.clone(), frame::Align::Center, true);
        let close_overlay = overlay.clone();
        form.cancel.connect_clicked(move |_| close_overlay.close(None));

        let submit: Rc<dyn Fn()> = {
            let (flyout, overlay, fallback_adapter) = (self.clone(), overlay.clone(), adapter.clone());
            let (ssid_entry, sec_dropdown, password_entry) =
                (form.ssid.clone(), form.security.clone(), form.password.clone());
            let (autoconnect, iface_dropdown, error_label) =
                (form.autoconnect.clone(), form.iface.clone(), form.error.clone());
            Rc::new(move || {
                let raw_ssid = ssid_entry.text().to_string();
                let ssid = raw_ssid.trim();
                if ssid.is_empty() || ssid.len() > MAX_SSID_BYTES {
                    error_label.set_label("Enter a network name (1 to 32 bytes)");
                    error_label.set_visible(true);
                    return;
                }
                let sec_idx = usize::try_from(sec_dropdown.selected()).unwrap_or(0);
                let sec = HIDDEN_SECURITY_CHOICES.get(sec_idx).map_or("WPA2", |(code, _)| *code);
                let password = (sec != "--").then(|| password_entry.text().to_string());
                if let Some(pw) = &password
                    && !(WPA_MIN_LEN..=WPA_MAX_LEN).contains(&pw.chars().count())
                {
                    error_label.set_label("A Wi-Fi password has 8 to 63 characters");
                    error_label.set_visible(true);
                    return;
                }
                let chosen_adapter = iface_dropdown
                    .as_ref()
                    .and_then(|dd| usize::try_from(dd.selected()).ok())
                    .and_then(|idx| adapters.get(idx))
                    .cloned()
                    .unwrap_or_else(|| fallback_adapter.clone());
                let auto = autoconnect.is_active();
                overlay.close(None);
                flyout.connect_hidden(ssid, &chosen_adapter, sec, password.as_deref(), auto);
            })
        };
        let submit_click = Rc::clone(&submit);
        form.connect.connect_clicked(move |_| submit_click());
        let submit_ssid = Rc::clone(&submit);
        form.ssid.connect_activate(move |_| submit_ssid());
        let submit_pw = Rc::clone(&submit);
        form.password.connect_activate(move |_| submit_pw());
        let submit_key = Rc::clone(&submit);
        let on_key: KeyHandler = Rc::new(move |keyval, _| {
            if matches!(keyval, gdk::Key::Return | gdk::Key::KP_Enter) {
                submit_key();
                return true;
            }
            false
        });
        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(form.card.upcast_ref(), Some(on_key), Some(form.ssid.upcast_ref()));
    }

    fn connect_hidden(&self, ssid: &str, adapter: &Device, sec: &str, password: Option<&str>, autoconnect: bool) {
        let profile = new_hidden_profile(ssid, adapter, sec, password, autoconnect);
        let (flyout, device, name, adapter) = (self.clone(), adapter.path.clone(), ssid.to_owned(), adapter.clone());
        dbus::spawn(async move {
            let started = flyout.0.client.add_and_activate(profile, &device, "/").await;
            let connection =
                started.as_ref().ok().and_then(|s| s.as_ref()).and_then(|s| flyout.0.client.connection(&s.connection));
            match (started, connection) {
                (Err(err), _) => flyout.say(&format!("Connection to {name} failed: {}", err.message), "", true),
                (Ok(Some(started)), Some(connection)) => {
                    flyout.say(&format!("Connecting to {}", connection.id()), "", false);
                    flyout.watch_activation(&started, Some(adapter));
                }
                (Ok(Some(started)), None) => {
                    flyout.say(&format!("Connecting to {name}"), "", false);
                    flyout.watch_activation(&started, Some(adapter));
                }
                _ => flyout.say(&format!("Connection to {name} failed"), "", true),
            }
        });
    }

    /// Prompt for credentials, auto-connect (on by default) and Wi-Fi interface before disconnecting the current network.
    fn new_network(&self, point: &AccessPoint, adapter: &Device) {
        let sec = security(point);
        if sec.contains("802.1X") {
            self.prompt_enterprise_connect(point, adapter.clone(), &sec);
        } else {
            self.prompt_connect(point, adapter.clone(), &sec);
        }
    }

    fn prompt_enterprise_connect(&self, point: &AccessPoint, adapter: Device, sec: &str) {
        let ssid = point.name();
        let adapters = self.0.client.wifi_adapters();
        let form = build_enterprise_form(&ssid, sec, &adapters, &adapter.interface);

        let overlay = Flyout::new(&format!("{NAME}-connect-eap"), self.0.anchor.clone(), frame::Align::Center, true);
        let close_overlay = overlay.clone();
        form.cancel.connect_clicked(move |_| close_overlay.close(None));

        let submit: Rc<dyn Fn()> = {
            let flyout = self.clone();
            let overlay = overlay.clone();
            let point = point.clone();
            let fallback_adapter = adapter;
            let adapters = adapters.clone();
            let eap_dropdown = form.eap.clone();
            let identity_entry = form.identity.clone();
            let password_entry = form.password.clone();
            let ca_entry = form.ca_cert.clone();
            let autoconnect = form.autoconnect.clone();
            let iface_dropdown = form.iface.clone();
            let error_label = form.error.clone();
            Rc::new(move || {
                let identity = identity_entry.text().trim().to_owned();
                let password = password_entry.text().to_string();
                let ca_raw = ca_entry.text().trim().to_owned();
                if identity.is_empty() {
                    error_label.set_label("Enter your username / identity");
                    error_label.set_visible(true);
                    return;
                }
                if password.is_empty() {
                    error_label.set_label("Enter your password");
                    error_label.set_visible(true);
                    return;
                }
                if !ca_raw.is_empty() && !Path::new(&ca_raw).is_file() {
                    error_label.set_label("CA certificate file does not exist");
                    error_label.set_visible(true);
                    return;
                }
                let eap_idx = usize::try_from(eap_dropdown.selected()).unwrap_or(0);
                let (eap, phase2, _) = EAP_CHOICES.get(eap_idx).copied().unwrap_or(EAP_CHOICES[0]);
                let chosen_adapter = iface_dropdown
                    .as_ref()
                    .and_then(|dd| usize::try_from(dd.selected()).ok())
                    .and_then(|idx| adapters.get(idx))
                    .cloned()
                    .unwrap_or_else(|| fallback_adapter.clone());
                let auto = autoconnect.is_active();
                let ca_cert = (!ca_raw.is_empty()).then_some(ca_raw);
                overlay.close(None);
                flyout.connect_enterprise(
                    &point,
                    &chosen_adapter,
                    eap,
                    phase2,
                    &identity,
                    &password,
                    ca_cert.as_deref(),
                    auto,
                );
            })
        };
        let submit_click = Rc::clone(&submit);
        form.connect.connect_clicked(move |_| submit_click());
        let submit_id = Rc::clone(&submit);
        form.identity.connect_activate(move |_| submit_id());
        let submit_pw = Rc::clone(&submit);
        form.password.connect_activate(move |_| submit_pw());
        let submit_key = Rc::clone(&submit);
        let on_key: KeyHandler = Rc::new(move |keyval, _| {
            if matches!(keyval, gdk::Key::Return | gdk::Key::KP_Enter) {
                submit_key();
                return true;
            }
            false
        });
        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(form.card.upcast_ref(), Some(on_key), Some(form.identity.upcast_ref()));
    }

    #[allow(clippy::too_many_arguments)]
    fn connect_enterprise(
        &self,
        point: &AccessPoint,
        adapter: &Device,
        eap: &str,
        phase2_auth: &str,
        identity: &str,
        password: &str,
        ca_cert_path: Option<&str>,
        autoconnect: bool,
    ) {
        let profile =
            new_enterprise_profile(point, adapter, eap, phase2_auth, identity, password, ca_cert_path, autoconnect);
        let (flyout, device, ap, name, adapter) =
            (self.clone(), adapter.path.clone(), point.path.clone(), point.name(), adapter.clone());
        dbus::spawn(async move {
            let started = flyout.0.client.add_and_activate(profile, &device, &ap).await;
            let connection =
                started.as_ref().ok().and_then(|s| s.as_ref()).and_then(|s| flyout.0.client.connection(&s.connection));
            match (started, connection) {
                (Err(err), _) => flyout.say(&format!("Connection to {name} failed: {}", err.message), "", true),
                (Ok(Some(started)), Some(connection)) => {
                    flyout.say(&format!("Connecting to {}", connection.id()), "", false);
                    flyout.watch_activation(&started, Some(adapter));
                }
                _ => flyout.say(&format!("Connection to {name} failed"), "", true),
            }
        });
    }

    fn prompt_connect(&self, point: &AccessPoint, adapter: Device, sec: &str) {
        let ssid = point.name();
        let secured = sec != "--";
        let adapters = self.0.client.wifi_adapters();
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("panel");
        card.add_css_class("overlay-card");
        let heading = gtk4::Label::builder().label(format!("Connect to {ssid}")).xalign(0.0).build();
        heading.add_css_class("title");
        card.append(&heading);
        let subtitle_text = if secured { format!("Security: {sec}") } else { "Open Network".to_owned() };
        let subtitle = gtk4::Label::builder().label(&subtitle_text).xalign(0.0).build();
        subtitle.add_css_class("setting-detail");
        card.append(&subtitle);

        let password_entry = secured.then(|| {
            let entry = gtk4::PasswordEntry::builder().show_peek_icon(true).hexpand(true).build();
            entry.set_placeholder_text(Some("Wi-Fi Password"));
            entry.update_property(&[gtk4::accessible::Property::Label(&format!("Password for {ssid}"))]);
            card.append(&entry);
            entry
        });

        let autoconnect = gtk4::CheckButton::with_label("Connect Automatically");
        autoconnect.set_active(true);
        card.append(&autoconnect);
        let iface_dropdown = build_interface_picker(&card, &adapters, &adapter.interface);

        let error_label = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        error_label.add_css_class("error");
        card.append(&error_label);

        let buttons =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
        let cancel = gtk4::Button::with_label("Cancel");
        cancel.add_css_class("pill");
        let connect = gtk4::Button::with_label("Connect");
        connect.add_css_class("pill");
        connect.add_css_class("primary");
        buttons.append(&cancel);
        buttons.append(&connect);
        card.append(&buttons);

        let overlay = Flyout::new(&format!("{NAME}-connect"), self.0.anchor.clone(), frame::Align::Center, true);
        let close_overlay = overlay.clone();
        cancel.connect_clicked(move |_| close_overlay.close(None));

        let submit: Rc<dyn Fn()> = {
            let flyout = self.clone();
            let overlay = overlay.clone();
            let point = point.clone();
            let fallback_adapter = adapter;
            let adapters = adapters.clone();
            let sec = sec.to_owned();
            let password_entry = password_entry.clone();
            let autoconnect = autoconnect.clone();
            let iface_dropdown = iface_dropdown.clone();
            let error_label = error_label.clone();
            Rc::new(move || {
                let password = password_entry.as_ref().map(|e| e.text().to_string());
                if let Some(pw) = &password
                    && sec.contains("WPA")
                    && !(WPA_MIN_LEN..=WPA_MAX_LEN).contains(&pw.chars().count())
                {
                    error_label.set_label("A Wi-Fi password has 8 to 63 characters");
                    error_label.set_visible(true);
                    return;
                }
                let chosen_adapter = iface_dropdown
                    .as_ref()
                    .and_then(|dd| usize::try_from(dd.selected()).ok())
                    .and_then(|idx| adapters.get(idx))
                    .cloned()
                    .unwrap_or_else(|| fallback_adapter.clone());
                let auto = autoconnect.is_active();
                overlay.close(None);
                flyout.connect_with_options(&point, &chosen_adapter, &sec, password.as_deref(), auto);
            })
        };
        let submit_click = Rc::clone(&submit);
        connect.connect_clicked(move |_| submit_click());
        if let Some(entry) = &password_entry {
            let submit_enter = Rc::clone(&submit);
            entry.connect_activate(move |_| submit_enter());
        }
        let submit_key = Rc::clone(&submit);
        let on_key: KeyHandler = Rc::new(move |keyval, _| {
            if matches!(keyval, gdk::Key::Return | gdk::Key::KP_Enter) {
                submit_key();
                return true;
            }
            false
        });
        let focus: gtk4::Widget = password_entry.map_or_else(|| connect.clone().upcast(), Cast::upcast);
        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(card.upcast_ref(), Some(on_key), Some(&focus));
    }

    fn connect_with_options(
        &self,
        point: &AccessPoint,
        adapter: &Device,
        sec: &str,
        password: Option<&str>,
        autoconnect: bool,
    ) {
        let profile = new_profile_with_options(point, adapter, sec, password, autoconnect);
        let (flyout, device, ap, name, adapter) =
            (self.clone(), adapter.path.clone(), point.path.clone(), point.name(), adapter.clone());
        dbus::spawn(async move {
            let started = flyout.0.client.add_and_activate(profile, &device, &ap).await;
            let connection =
                started.as_ref().ok().and_then(|s| s.as_ref()).and_then(|s| flyout.0.client.connection(&s.connection));
            match (started, connection) {
                (Err(err), _) => flyout.say(&format!("Connection to {name} failed: {}", err.message), "", true),
                (Ok(Some(started)), Some(connection)) => {
                    flyout.say(&format!("Connecting to {}", connection.id()), "", false);
                    flyout.watch_activation(&started, Some(adapter));
                }
                _ => flyout.say(&format!("Connection to {name} failed"), "", true),
            }
        });
    }

    fn toggle_monitor(&self, iface: &str, enable: bool) {
        let mode = if enable { "on" } else { "off" };
        let argv =
            vec![PKEXEC.to_owned(), HELPER.to_owned(), "wifi-monitor".to_owned(), iface.to_owned(), mode.to_owned()];
        (self.0.desktop.spawn)(&argv);
        let state = if enable { "Enabling" } else { "Disabling" };
        self.say(&format!("{state} monitor mode on {iface}"), "", false);
    }

    fn set_wifi(&self, on: bool) {
        self.0.client.set_flag("WirelessEnabled", on);
        self.say(&format!("WiFi {}", if on { "enabled" } else { "disabled" }), "", false);
    }

    fn set_wwan(&self, on: bool) {
        self.0.client.set_flag("WwanEnabled", on);
        self.say(&format!("Wwan {}", if on { "enabled" } else { "disabled" }), "", false);
    }

    fn networking_on(&self) {
        self.0.client.enable();
        self.say("Networking enabled", "", false);
    }

    fn active_primary_connection(&self) -> Option<Active> {
        let active = self.0.client.active_connections();
        let connections = self.0.client.connections();
        if let Some(adapter) = self.current_adapter() {
            let found = access_points(&self.0.client, &adapter, &active, &connections);
            if let Some(conn) = found.active_connection {
                return Some(conn);
            }
            if let Some(conn) = active.iter().find(|a| a.devices.iter().any(|d| d == &adapter.path)) {
                return Some(conn.clone());
            }
        }
        active.into_iter().find(|a| {
            let profile = self.0.client.connection(&a.connection);
            let is_loopback = profile.as_ref().is_some_and(|p| p.is_type("loopback"));
            let is_internal = profile.as_ref().is_some_and(|p| self.is_internal(p));
            !is_loopback && !is_internal
        })
    }

    fn show_hotspot(&self) {
        if let Some(active) = self.0.client.active_hotspot() {
            let profile_path = active.connection.clone();
            let ssid = self
                .0
                .client
                .connection(&profile_path)
                .and_then(|p| p.wireless_ssid())
                .map_or_else(|| active.id.clone(), |s| nm::ssid_to_utf8(&s));
            let flyout = self.clone();
            dbus::spawn(async move {
                let password = flyout
                    .0
                    .client
                    .get_secrets(&profile_path, "802-11-wireless-security")
                    .await
                    .ok()
                    .and_then(|s| extract_secret(&s))
                    .unwrap_or_default();
                flyout.open_hotspot_active_card(&ssid, &password);
            });
            return;
        }
        let Some(adapter) = self.current_adapter() else {
            self.say("No Wi-Fi adapter available for hotspot", "", true);
            return;
        };
        self.open_hotspot_setup_card(&adapter);
    }

    #[allow(clippy::too_many_lines)]
    fn open_hotspot_setup_card(&self, adapter: &Device) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("panel");
        card.add_css_class("overlay-card");

        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let heading = gtk4::Label::builder().label("Wi-Fi Hotspot").xalign(0.0).hexpand(true).build();
        heading.add_css_class("title");
        let gear_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        gear_btn.add_css_class("pill");
        gear_btn.set_tooltip_text(Some("Advanced hotspot & profile settings"));
        gear_btn.update_property(&[gtk4::accessible::Property::Label("Advanced hotspot settings")]);
        header.append(&heading);
        header.append(&gear_btn);
        card.append(&header);

        let sub = gtk4::Label::builder()
            .label(format!(
                "Share this computer's Internet connection over {} with a scannable QR code.",
                adapter.interface
            ))
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("setting-detail");
        card.append(&sub);

        let host = std::fs::read_to_string("/etc/hostname")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "NeoDesk".to_owned());
        let default_ssid = format!("NeoDesk-{host}");
        let default_ssid: String = default_ssid.chars().take(32).collect();
        let default_pw = nm::default_hotspot_passphrase();

        let ssid_lbl = gtk4::Label::builder().label("Hotspot network name").xalign(0.0).build();
        ssid_lbl.add_css_class("setting-label");
        let ssid_entry = gtk4::Entry::builder().text(&default_ssid).placeholder_text("NeoDesk-Hotspot").build();
        card.append(&ssid_lbl);
        card.append(&ssid_entry);

        let pw_lbl = gtk4::Label::builder().label("WPA2 password (8–63 characters)").xalign(0.0).build();
        pw_lbl.add_css_class("setting-label");
        let pw_entry = gtk4::Entry::builder().text(&default_pw).placeholder_text("Hotspot password").build();
        card.append(&pw_lbl);
        card.append(&pw_entry);

        let error_label = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        error_label.add_css_class("error");
        card.append(&error_label);

        let buttons =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
        let cancel_btn = gtk4::Button::with_label("Cancel");
        cancel_btn.add_css_class("pill");
        let start_btn = gtk4::Button::with_label("Start Hotspot");
        start_btn.add_css_class("pill");
        start_btn.add_css_class("primary");
        buttons.append(&cancel_btn);
        buttons.append(&start_btn);
        card.append(&buttons);

        let overlay = Flyout::new(&format!("{NAME}-hotspot"), self.0.anchor.clone(), frame::Align::Center, true);
        let close_cancel = overlay.clone();
        cancel_btn.connect_clicked(move |_| close_cancel.close(None));
        {
            let close_gear = overlay.clone();
            let flyout_gear = self.clone();
            gear_btn.connect_clicked(move |_| {
                close_gear.close(None);
                flyout_gear.open_hotspot_settings();
            });
        }

        let submit: Rc<dyn Fn()> = {
            let flyout = self.clone();
            let overlay = overlay.clone();
            let device_path = adapter.path.clone();
            let iface = adapter.interface.clone();
            let ssid_entry = ssid_entry.clone();
            let pw_entry = pw_entry.clone();
            let error_label = error_label.clone();
            let start_btn = start_btn.clone();
            Rc::new(move || {
                let ssid = ssid_entry.text().trim().to_owned();
                let pw = pw_entry.text().to_string();
                if let Err(err) = nm::hotspot_settings(&ssid, &pw, Some(&iface)) {
                    error_label.set_label(&err.message);
                    error_label.set_visible(true);
                    return;
                }
                error_label.set_visible(false);
                start_btn.set_sensitive(false);
                start_btn.set_label("Starting…");
                let flyout = flyout.clone();
                let overlay = overlay.clone();
                let device_path = device_path.clone();
                let iface = iface.clone();
                let error_label = error_label.clone();
                let start_btn = start_btn.clone();
                dbus::spawn(async move {
                    match flyout.0.client.start_hotspot(&ssid, &pw, &device_path, Some(&iface)).await {
                        Ok(_) => {
                            overlay.close(None);
                            flyout.say("Wi-Fi Hotspot started", &format!("Broadcasting {ssid}"), false);
                            flyout.open_hotspot_active_card(&ssid, &pw);
                        }
                        Err(err) => {
                            start_btn.set_sensitive(true);
                            start_btn.set_label("Start Hotspot");
                            error_label.set_label(&format!("Could not start hotspot: {}", err.message));
                            error_label.set_visible(true);
                        }
                    }
                });
            })
        };
        let submit_click = Rc::clone(&submit);
        start_btn.connect_clicked(move |_| submit_click());
        let submit_enter = Rc::clone(&submit);
        pw_entry.connect_activate(move |_| submit_enter());

        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(card.upcast_ref(), None, Some(start_btn.upcast_ref()));
    }

    fn open_hotspot_active_card(&self, ssid: &str, password: &str) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("panel");
        card.add_css_class("overlay-card");

        let heading = gtk4::Label::builder().label("Wi-Fi Hotspot Active").xalign(0.0).build();
        heading.add_css_class("title");
        card.append(&heading);

        let sub = gtk4::Label::builder()
            .label("Scan with a phone or tablet camera to join automatically.")
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("setting-detail");
        card.append(&sub);

        let pw_opt = (!password.is_empty()).then_some(password);
        if let Some(qr_frame) = build_wifi_qr_card(ssid, pw_opt, "WPA2") {
            card.append(&qr_frame);
        }

        let details = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        details.add_css_class("info-box");
        for (k, v) in [("Network Name", ssid), ("Password", if password.is_empty() { "Open" } else { password })] {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            row.add_css_class("info");
            let kl = gtk4::Label::builder().label(k).xalign(0.0).hexpand(true).build();
            kl.add_css_class("info-label");
            let vl = gtk4::Label::builder().label(v).xalign(1.0).selectable(true).can_focus(false).build();
            vl.add_css_class("info-value");
            row.append(&kl);
            row.append(&vl);
            details.append(&row);
        }
        card.append(&details);

        let buttons =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
        if !password.is_empty() {
            let copy_btn = gtk4::Button::with_label("Copy Password");
            copy_btn.add_css_class("pill");
            let pw_owned = password.to_owned();
            copy_btn.connect_clicked(move |btn| {
                btn.set_label(copy_result(&neodesk_core::launching::copy_secret(&pw_owned)));
            });
            buttons.append(&copy_btn);
        }
        let stop_btn = gtk4::Button::with_label("Stop Hotspot");
        stop_btn.add_css_class("pill");
        stop_btn.add_css_class("destructive-action");
        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill");
        close_btn.add_css_class("primary");
        buttons.append(&stop_btn);
        buttons.append(&close_btn);
        card.append(&buttons);

        let overlay = Flyout::new(&format!("{NAME}-hotspot"), self.0.anchor.clone(), frame::Align::Center, true);
        let close_ov = overlay.clone();
        close_btn.connect_clicked(move |_| close_ov.close(None));
        let stop_ov = overlay.clone();
        let flyout = self.clone();
        stop_btn.connect_clicked(move |_| {
            stop_ov.close(None);
            let flyout = flyout.clone();
            dbus::spawn(async move {
                match flyout.0.client.stop_hotspot().await {
                    Ok(()) => flyout.say("Wi-Fi Hotspot stopped", "", false),
                    Err(err) => flyout.say("Could not stop hotspot", &err.message, true),
                }
            });
        });

        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(card.upcast_ref(), None, Some(close_btn.upcast_ref()));
    }

    fn show_network_info(&self) {
        let Some(active_conn) = self.active_primary_connection() else {
            self.say("Not connected to a network", "", true);
            return;
        };
        let info = self.0.client.live_info(&active_conn);
        if info.kind == "802-11-wireless" {
            let profile_path = active_conn.connection;
            let flyout = self.clone();
            dbus::spawn(async move {
                let secret = match flyout.0.client.get_secrets(&profile_path, "802-11-wireless-security").await {
                    Ok(secrets) => Ok(extract_secret(&secrets)),
                    Err(err) => Err(err.message),
                };
                flyout.open_network_info_card(&info, Some(secret));
            });
        } else {
            self.open_network_info_card(&info, None);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn open_network_info_card(&self, info: &nm::LiveConnectionInfo, secret: Option<Result<Option<String>, String>>) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("panel");
        card.add_css_class("overlay-card");

        let is_wifi = info.kind == "802-11-wireless";
        let display_name = if info.ssid.is_empty() { info.name.clone() } else { info.ssid.clone() };
        let heading = gtk4::Label::builder().label(&display_name).xalign(0.0).build();
        heading.add_css_class("title");
        card.append(&heading);

        let sec_text = info.wifi_security_flags.map_or_else(
            || if is_wifi { "WPA2".to_owned() } else { "Ethernet".to_owned() },
            |(flags, wpa, rsn)| {
                let ap = AccessPoint { flags, wpa_flags: wpa, rsn_flags: rsn, ..AccessPoint::default() };
                security(&ap)
            },
        );
        let mut sub_parts = Vec::new();
        if !info.interface.is_empty() {
            sub_parts.push(info.interface.clone());
        }
        if is_wifi {
            let band_str = band(info.frequency_mhz);
            if !band_str.is_empty() {
                if info.channel > 0 {
                    sub_parts.push(format!("{band_str} (Ch {})", info.channel));
                } else {
                    sub_parts.push(band_str.to_owned());
                }
            }
            sub_parts.push(if sec_text == "--" { "Open".to_owned() } else { sec_text.clone() });
            if info.strength > 0 {
                sub_parts.push(format!("{}%", info.strength));
            }
        } else if !info.kind.is_empty() {
            sub_parts.push(if info.kind == WIRED_SETTING { "Ethernet".to_owned() } else { info.kind.clone() });
        }
        if let Some(mbps) = info.speed_mbps {
            sub_parts.push(format!("{mbps} Mbps"));
        }
        let sub = gtk4::Label::builder().label(sub_parts.join(" \u{00b7} ")).xalign(0.0).wrap(true).build();
        sub.add_css_class("setting-detail");
        card.append(&sub);

        // Live IP / Gateway / DNS / MAC details.
        let details_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        details_box.add_css_class("info-box");
        let add_info_row = |label_txt: &str, value_txt: &str| {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            row.add_css_class("info");
            let k = gtk4::Label::builder().label(label_txt).xalign(0.0).hexpand(true).build();
            k.add_css_class("info-label");
            let v = gtk4::Label::builder().label(value_txt).xalign(1.0).selectable(true).can_focus(false).build();
            v.add_css_class("info-value");
            row.append(&k);
            row.append(&v);
            details_box.append(&row);
        };
        let ip4 =
            if info.ipv4_addresses.is_empty() { "Not assigned".to_owned() } else { info.ipv4_addresses.join(", ") };
        add_info_row("IPv4 Address", &ip4);
        if !info.ipv4_gateway.is_empty() {
            add_info_row("Gateway", &info.ipv4_gateway);
        }
        if !info.ipv4_dns.is_empty() {
            add_info_row("DNS", &info.ipv4_dns.join(", "));
        }
        if let Some(ip6) = info.ipv6_addresses.first() {
            add_info_row("IPv6 Address", ip6);
        }
        if !info.hw_address.is_empty() {
            add_info_row("Hardware MAC", &info.hw_address);
        }
        card.append(&details_box);

        // Private vs Public network profile (wired natively to NetworkManager connection.zone + firewalld).
        if !info.profile_path.is_empty() {
            let zone_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            let zone_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let zone_lbl = gtk4::Label::builder().label("Network Profile").xalign(0.0).hexpand(true).build();
            zone_lbl.add_css_class("setting-label");
            zone_hdr.append(&zone_lbl);

            let is_private = nm::is_private_zone(&info.zone);
            let private_btn = gtk4::ToggleButton::with_label("Private");
            private_btn.add_css_class("pill");
            private_btn.set_active(is_private);
            let public_btn = gtk4::ToggleButton::with_label("Public");
            public_btn.add_css_class("pill");
            public_btn.set_group(Some(&private_btn));
            public_btn.set_active(!is_private);
            zone_hdr.append(&private_btn);
            zone_hdr.append(&public_btn);
            zone_box.append(&zone_hdr);

            let zone_desc = |priv_mode: bool| {
                if priv_mode {
                    "Private (Home / Work): allows LAN discovery, printers & file sharing"
                } else {
                    "Public (Untrusted): finds printers, hides shared files & blocks other inbound LAN traffic"
                }
            };
            let zone_hint = gtk4::Label::builder().label(zone_desc(is_private)).xalign(0.0).wrap(true).build();
            zone_hint.add_css_class("setting-detail");
            zone_box.append(&zone_hint);

            let wire_zone = |btn: &gtk4::ToggleButton, target_zone: &'static str, priv_mode: bool| {
                let flyout = self.clone();
                let profile_path = info.profile_path.clone();
                let hint = zone_hint.clone();
                btn.connect_toggled(move |b| {
                    if !b.is_active() {
                        return;
                    }
                    hint.set_label(zone_desc(priv_mode));
                    let flyout = flyout.clone();
                    let profile_path = profile_path.clone();
                    dbus::spawn(async move {
                        if let Err(err) = flyout.0.client.set_connection_zone(&profile_path, target_zone).await {
                            flyout.say("Could not update network profile", &err.message, true);
                        }
                    });
                });
            };
            wire_zone(&private_btn, nm::ZONE_PRIVATE, true);
            wire_zone(&public_btn, nm::ZONE_PUBLIC, false);
            card.append(&zone_box);
        }

        // Wi-Fi QR code (ISO/IEC 18004 quiet zone = 4 modules) & password section.
        let mut copyable_pw: Option<String> = None;
        if let Some(secret_res) = secret {
            let (secret_text, qr_password) = match secret_res {
                Ok(Some(pw)) => {
                    copyable_pw = Some(pw.clone());
                    (pw, Some(Some(copyable_pw.clone().unwrap_or_default())))
                }
                Ok(None) => ("Open network (no password)".to_owned(), Some(None)),
                Err(msg) => (format!("Could not read password: {msg}"), None),
            };
            if let Some(pw_opt) = qr_password
                && let Some(qr_frame) = build_wifi_qr_card(&display_name, pw_opt.as_deref(), &sec_text)
            {
                card.append(&qr_frame);
            }
            let pw_lbl = gtk4::Label::builder().label("Wi-Fi Password").xalign(0.0).build();
            pw_lbl.add_css_class("setting-label");
            card.append(&pw_lbl);
            let box_label = gtk4::Label::builder()
                .label(&secret_text)
                .xalign(0.0)
                .selectable(true)
                .can_focus(false)
                .wrap(true)
                .max_width_chars(38)
                .build();
            box_label.add_css_class("secret-box");
            card.append(&box_label);
        }

        let buttons =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
        let overlay = Flyout::new(&format!("{NAME}-password"), self.0.anchor.clone(), frame::Align::Center, true);

        let speed_btn = gtk4::Button::with_label("Speed Test");
        speed_btn.add_css_class("pill");
        let speed_flyout = self.clone();
        let speed_closer = overlay.clone();
        speed_btn.connect_clicked(move |_| {
            speed_closer.close(None);
            speed_flyout.open_speed_test_card();
        });
        buttons.append(&speed_btn);

        if let Some(pw_copy) = copyable_pw {
            let copy_btn = gtk4::Button::with_label("Copy Password");
            copy_btn.add_css_class("pill");
            copy_btn.add_css_class("primary");
            copy_btn.connect_clicked(move |btn| {
                btn.set_label(copy_result(&neodesk_core::launching::copy_secret(&pw_copy)));
            });
            buttons.append(&copy_btn);
        }
        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill");
        buttons.append(&close_btn);
        card.append(&buttons);

        let closer = overlay.clone();
        close_btn.connect_clicked(move |_| closer.close(None));
        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(card.upcast_ref(), None, Some(close_btn.upcast_ref()));
    }

    #[allow(clippy::too_many_lines)]
    fn open_speed_test_card(&self) {
        enum SpeedMsg {
            Progress(neodesk_services::speedtest::SpeedProgress),
            Done(Result<neodesk_services::speedtest::SpeedResult, String>),
        }

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        card.add_css_class("panel");
        card.add_css_class("overlay-card");

        let heading = gtk4::Label::builder().label("Internet Speed Test").xalign(0.0).build();
        heading.add_css_class("title");
        card.append(&heading);

        let conn_label = self.active_primary_connection().map_or_else(
            || "Active Internet connection".to_owned(),
            |a| {
                let info = self.0.client.live_info(&a);
                let name = if info.ssid.is_empty() { info.name } else { info.ssid };
                if info.interface.is_empty() { name } else { format!("{name} \u{00b7} {}", info.interface) }
            },
        );
        let sub = gtk4::Label::builder().label(&conn_label).xalign(0.0).build();
        sub.add_css_class("setting-detail");
        card.append(&sub);

        let status = gtk4::Label::builder().label("Starting speed test…").xalign(0.0).wrap(true).build();
        status.add_css_class("setting-label");
        card.append(&status);

        let progress = gtk4::ProgressBar::new();
        progress.set_fraction(0.04);
        card.append(&progress);

        let make_tile = |title: &str| {
            let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            tile.add_css_class("metric-tile");
            tile.set_hexpand(true);
            let lbl = gtk4::Label::builder().label(title).xalign(0.0).build();
            lbl.add_css_class("metric-label");
            let val = gtk4::Label::builder().label("—").xalign(0.0).build();
            val.add_css_class("metric-value");
            let extra = gtk4::Label::builder().label(" ").xalign(0.0).build();
            extra.add_css_class("setting-detail");
            tile.append(&lbl);
            tile.append(&val);
            tile.append(&extra);
            (tile, val, extra)
        };
        let metrics =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).homogeneous(true).build();
        let (down_tile, down_val, down_extra) = make_tile("DOWNLOAD");
        let (up_tile, up_val, up_extra) = make_tile("UPLOAD");
        let (ping_tile, ping_val, ping_extra) = make_tile("PING");
        metrics.append(&down_tile);
        metrics.append(&up_tile);
        metrics.append(&ping_tile);
        card.append(&metrics);

        let server_lbl = gtk4::Label::builder().label("Server: Cloudflare").xalign(0.0).build();
        server_lbl.add_css_class("setting-detail");
        card.append(&server_lbl);

        let buttons =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
        let copy_btn = gtk4::Button::with_label("Copy Result");
        copy_btn.add_css_class("pill");
        copy_btn.set_sensitive(false);
        let retry_btn = gtk4::Button::with_label("Test Again");
        retry_btn.add_css_class("pill");
        retry_btn.add_css_class("primary");
        retry_btn.set_sensitive(false);
        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill");
        buttons.append(&copy_btn);
        buttons.append(&retry_btn);
        buttons.append(&close_btn);
        card.append(&buttons);

        let last_summary: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let copy_summary = Rc::clone(&last_summary);
        copy_btn.connect_clicked(move |btn| {
            let text = copy_summary.borrow().clone();
            if !text.is_empty() {
                btn.set_label(copy_result(&neodesk_core::launching::copy_text(&text)));
            }
        });

        let cancel_slot: Rc<RefCell<Arc<AtomicBool>>> = Rc::new(RefCell::new(Arc::new(AtomicBool::new(false))));
        let start_run: Rc<dyn Fn()> = {
            let (status, progress, down_val, down_extra, up_val, up_extra, ping_val, ping_extra, server_lbl) = (
                status.clone(),
                progress.clone(),
                down_val.clone(),
                down_extra.clone(),
                up_val.clone(),
                up_extra.clone(),
                ping_val.clone(),
                ping_extra.clone(),
                server_lbl.clone(),
            );
            let (copy_btn, retry_btn, last_summary, cancel_slot) =
                (copy_btn.clone(), retry_btn.clone(), Rc::clone(&last_summary), Rc::clone(&cancel_slot));
            Rc::new(move || {
                cancel_slot.borrow().store(true, Ordering::Relaxed);
                let cancel = Arc::new(AtomicBool::new(false));
                cancel_slot.replace(Arc::clone(&cancel));
                status.remove_css_class("error");
                status.set_label("Connecting to speed test server…");
                progress.set_fraction(0.04);
                down_val.set_label("—");
                down_extra.set_label(" ");
                up_val.set_label("—");
                up_extra.set_label(" ");
                ping_val.set_label("—");
                ping_extra.set_label(" ");
                server_lbl.set_label("Server: Cloudflare");
                copy_btn.set_label("Copy Result");
                copy_btn.set_sensitive(false);
                retry_btn.set_sensitive(false);

                let (tx, rx) = mpsc::channel::<SpeedMsg>();
                let thread_cancel = Arc::clone(&cancel);
                std::thread::spawn(move || {
                    let progress_tx = tx.clone();
                    let res = neodesk_services::speedtest::run_speed_test(&thread_cancel, move |p| {
                        let _ = progress_tx.send(SpeedMsg::Progress(p));
                    });
                    let _ = tx.send(SpeedMsg::Done(res));
                });

                let (status, progress, down_val, down_extra, up_val, up_extra, ping_val, ping_extra, server_lbl) = (
                    status.clone(),
                    progress.clone(),
                    down_val.clone(),
                    down_extra.clone(),
                    up_val.clone(),
                    up_extra.clone(),
                    ping_val.clone(),
                    ping_extra.clone(),
                    server_lbl.clone(),
                );
                let (copy_btn, retry_btn, last_summary) =
                    (copy_btn.clone(), retry_btn.clone(), Rc::clone(&last_summary));
                glib::timeout_add_local(Duration::from_millis(60), move || {
                    loop {
                        match rx.try_recv() {
                            Ok(SpeedMsg::Progress(p)) => {
                                status.set_label(&p.label);
                                progress.set_fraction(p.fraction.clamp(0.0, 1.0));
                                if let Some(ms) = p.ping_ms {
                                    ping_val.set_label(&format!("{ms:.1} ms"));
                                }
                                if let Some(jit) = p.jitter_ms {
                                    ping_extra.set_label(&format!("Jitter {jit:.1} ms"));
                                }
                                if let Some(down) = p.download_mbps {
                                    down_val.set_label(&neodesk_services::speedtest::format_mbps(down));
                                }
                                if let Some(up) = p.upload_mbps {
                                    up_val.set_label(&neodesk_services::speedtest::format_mbps(up));
                                }
                            }
                            Ok(SpeedMsg::Done(Ok(res))) => {
                                status.set_label("Speed test complete");
                                progress.set_fraction(1.0);
                                down_val.set_label(&neodesk_services::speedtest::format_mbps(res.download_mbps));
                                down_extra.set_label("Download");
                                up_val.set_label(&neodesk_services::speedtest::format_mbps(res.upload_mbps));
                                up_extra.set_label("Upload");
                                ping_val.set_label(&format!("{:.1} ms", res.ping_ms));
                                ping_extra.set_label(&format!("Jitter {:.1} ms", res.jitter_ms));
                                server_lbl.set_label(&format!("Server: {}", res.server));
                                last_summary.replace(neodesk_services::speedtest::format_summary(&res));
                                copy_btn.set_sensitive(true);
                                retry_btn.set_sensitive(true);
                                return glib::ControlFlow::Break;
                            }
                            Ok(SpeedMsg::Done(Err(msg))) => {
                                status.add_css_class("error");
                                status.set_label(&msg);
                                progress.set_fraction(0.0);
                                retry_btn.set_sensitive(true);
                                return glib::ControlFlow::Break;
                            }
                            Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                            Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                        }
                    }
                });
            })
        };

        let rerun = Rc::clone(&start_run);
        retry_btn.connect_clicked(move |_| rerun());

        let overlay = Flyout::new(&format!("{NAME}-speedtest"), self.0.anchor.clone(), frame::Align::Center, true);
        let cancel_on_close = Rc::clone(&cancel_slot);
        overlay.on_close(Rc::new(move |action| {
            cancel_on_close.borrow().store(true, Ordering::Relaxed);
            if let Some(action) = action {
                action();
            }
        }));
        let closer = overlay.clone();
        close_btn.connect_clicked(move |_| closer.close(None));
        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(card.upcast_ref(), None, Some(close_btn.upcast_ref()));
        start_run();
    }

    fn rescan(&self) {
        let Some(adapter) = self.current_adapter() else { return };
        let weak = self.weak();
        let client = Rc::clone(&self.0.client);
        let notify = self.0.notify.clone();
        dbus::spawn(async move {
            match client.request_scan(&adapter.path).await {
                Err(err) => notify.send(
                    &format!("WiFi scan failed: {}", err.message),
                    "",
                    Some(Urgency::Critical),
                    NOTIFY_TIMEOUT_MS,
                ),
                Ok(()) => notify.send("WiFi scan running...", "", Some(Urgency::Low), NOTIFY_TIMEOUT_MS),
            }
            let Some(inner) = weak.upgrade() else { return };
            if inner.rescan_cancelled.get() {
                return;
            }
            // networkmanager-dmenu showed the networks again after the delay whatever the answer
            let timer_weak = Rc::downgrade(&inner);
            let source = glib::timeout_add_local_once(RESCAN_DELAY, move || {
                let Some(inner) = timer_weak.upgrade() else { return };
                inner.rescan_timer.replace(None);
                if inner.rescan_cancelled.get() {
                    return;
                }
                let flyout = NetworkFlyout(inner);
                flyout.say("WiFi scan complete", "", false);
                let again = NetworkFlyout::new(
                    Rc::clone(&flyout.0.client),
                    flyout.0.anchor.clone(),
                    flyout.0.notify.clone(),
                    Some(flyout.0.desktop.clone()),
                );
                flyout.0.follow_up.replace(again.menu());
                flyout.0.again.replace(Some(again.clone()));
                again.open();
            });
            if let Some(previous) = inner.rescan_timer.replace(Some(source)) {
                previous.remove();
            }
        });
    }

    fn choose(&self, title: &str, heading: &str, connections: &[Profile], then: &Then) {
        let items = connections
            .iter()
            .zip(unique_names(connections))
            .map(|(connection, name)| {
                let (then, connection) = (Rc::clone(then), connection.clone());
                Item::new(label(&name), Some(self.act(move |f| then(f, &connection))))
            })
            .collect();
        let section = Section { title: heading.to_owned(), headers: None, items };
        let menu = Menu::new(NAME, self.0.anchor.clone(), MenuSpec::new(title, "", &COLUMNS, vec![section]));
        self.0.follow_up.replace(Some(menu.clone()));
        menu.open();
    }
}

/// What a "Copy" button says after its click.
fn copy_result(copied: &std::io::Result<()>) -> &'static str {
    if copied.is_ok() { "Copied" } else { "Could not copy" }
}

fn build_wifi_qr_card(ssid: &str, password: Option<&str>, sec_text: &str) -> Option<gtk4::Box> {
    let payload = neodesk_services::qr::wifi_payload(ssid, password, sec_text);
    let matrix = neodesk_services::qr::encode(payload.as_bytes())?;
    let qr_frame = gtk4::Box::builder().halign(gtk4::Align::Center).build();
    qr_frame.add_css_class("qr-card");
    let qr_area = gtk4::DrawingArea::builder().content_width(184).content_height(184).build();
    qr_area.update_property(&[gtk4::accessible::Property::Label(&format!("QR code for {ssid}"))]);
    qr_area.set_draw_func(move |_, cr, width, height| {
        let quiet = 4_usize;
        let total = matrix.size + quiet * 2;
        #[allow(clippy::cast_precision_loss)]
        let cell = (f64::from(width.min(height)) / total as f64).floor().max(1.0);
        #[allow(clippy::cast_precision_loss)]
        let drawn = cell * total as f64;
        let ox = ((f64::from(width) - drawn) / 2.0).floor();
        let oy = ((f64::from(height) - drawn) / 2.0).floor();
        cr.set_antialias(cairo::Antialias::None);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.paint();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        for y in 0..matrix.size {
            for x in 0..matrix.size {
                if matrix.get(x, y) {
                    #[allow(clippy::cast_precision_loss)]
                    cr.rectangle(ox + (x + quiet) as f64 * cell, oy + (y + quiet) as f64 * cell, cell, cell);
                }
            }
        }
        let _ = cr.fill();
    });
    qr_frame.append(&qr_area);
    Some(qr_frame)
}

fn owned(value: &Variant<'_>) -> OwnedVariant {
    value.try_to_owned().unwrap_or_else(|_| OwnedVariant::from(false))
}

/// A profile for a network not saved before, with default auto-connect enabled and no embedded password.
#[must_use]
pub fn new_profile(point: &AccessPoint, adapter: &Device, sec: &str) -> HashMap<String, HashMap<String, OwnedVariant>> {
    new_profile_with_options(point, adapter, sec, None, true)
}

/// A profile for a network not saved before, with explicit `password` and `autoconnect` flag.
#[must_use]
pub fn new_profile_with_options(
    point: &AccessPoint,
    adapter: &Device,
    sec: &str,
    password: Option<&str>,
    autoconnect: bool,
) -> HashMap<String, HashMap<String, OwnedVariant>> {
    build_wifi_profile(point.ssid.as_deref(), &point.name(), adapter, sec, password, autoconnect, false)
}

/// A profile for a hidden Wi-Fi network (`802-11-wireless.hidden = true`).
#[must_use]
pub fn new_hidden_profile(
    ssid: &str,
    adapter: &Device,
    sec: &str,
    password: Option<&str>,
    autoconnect: bool,
) -> HashMap<String, HashMap<String, OwnedVariant>> {
    build_wifi_profile(Some(ssid.as_bytes()), ssid, adapter, sec, password, autoconnect, true)
}

fn build_wifi_profile(
    ssid_bytes: Option<&[u8]>,
    name: &str,
    adapter: &Device,
    sec: &str,
    password: Option<&str>,
    autoconnect: bool,
    hidden: bool,
) -> HashMap<String, HashMap<String, OwnedVariant>> {
    let text = |s: &str| owned(&Variant::from(s.to_owned()));
    let mut profile = HashMap::new();
    profile.insert(
        "connection".to_owned(),
        HashMap::from([
            ("id".to_owned(), text(name)),
            ("uuid".to_owned(), text(&glib::uuid_string_random())),
            ("type".to_owned(), text("802-11-wireless")),
            ("autoconnect".to_owned(), owned(&Variant::from(autoconnect))),
            ("interface-name".to_owned(), text(&adapter.interface)),
        ]),
    );
    let mut wireless = HashMap::from([("mode".to_owned(), text("infrastructure"))]);
    if let Some(ssid) = ssid_bytes {
        wireless.insert("ssid".to_owned(), owned(&Variant::from(ssid.to_vec())));
    }
    if hidden {
        wireless.insert("hidden".to_owned(), owned(&Variant::from(true)));
    }
    if let Some(mac) = nm::hwaddr_aton(&adapter.permanent_hw_address) {
        wireless.insert("mac-address".to_owned(), owned(&Variant::from(mac)));
    }
    profile.insert("802-11-wireless".to_owned(), wireless);
    for config in ["ipv4", "ipv6"] {
        profile.insert(config.to_owned(), HashMap::from([("method".to_owned(), text("auto"))]));
    }
    if sec != "--" {
        let mut secured = HashMap::new();
        if sec.contains("WPA") {
            // Only force SAE on WPA3-only networks; WPA2/WPA3 transition APs work reliably with wpa-psk under iwd.
            let wpa3_only = sec.contains("WPA3") && !sec.contains("WPA2") && !sec.contains("WPA1");
            secured.insert("key-mgmt".to_owned(), text(if wpa3_only { "sae" } else { "wpa-psk" }));
            if let Some(pw) = password.filter(|p| !p.is_empty()) {
                secured.insert("psk".to_owned(), text(pw));
            }
        } else if sec.contains("WEP") {
            secured.insert("key-mgmt".to_owned(), text("None"));
            secured.insert("wep-key-type".to_owned(), owned(&Variant::U32(2))); // NM_WEP_KEY_TYPE_PASSPHRASE
            if let Some(pw) = password.filter(|p| !p.is_empty()) {
                secured.insert("wep-key0".to_owned(), text(pw));
            }
        }
        profile.insert("802-11-wireless-security".to_owned(), secured);
    }
    profile
}

/// A profile for an Enterprise WPA2/WPA3 802.1X Wi-Fi network (`wpa-eap` + `802-1x`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn new_enterprise_profile(
    point: &AccessPoint,
    adapter: &Device,
    eap: &str,
    phase2_auth: &str,
    identity: &str,
    password: &str,
    ca_cert_path: Option<&str>,
    autoconnect: bool,
) -> HashMap<String, HashMap<String, OwnedVariant>> {
    let text = |s: &str| owned(&Variant::from(s.to_owned()));
    let mut profile = build_wifi_profile(point.ssid.as_deref(), &point.name(), adapter, "--", None, autoconnect, false);
    profile.insert("802-11-wireless-security".to_owned(), HashMap::from([("key-mgmt".to_owned(), text("wpa-eap"))]));
    let mut dot1x = HashMap::from([
        ("eap".to_owned(), owned(&Variant::from(vec![eap.to_owned()]))),
        ("phase2-auth".to_owned(), text(phase2_auth)),
        ("identity".to_owned(), text(identity)),
        ("password".to_owned(), text(password)),
    ]);
    if let Some(ca_path) = ca_cert_path.filter(|p| !p.is_empty()) {
        // NetworkManager `802-1x.ca-cert` expects a NUL-terminated `file://` URI byte array.
        let mut uri = format!("file://{ca_path}\0").into_bytes();
        if ca_path.starts_with("file://") {
            uri = format!("{ca_path}\0").into_bytes();
        }
        dot1x.insert("ca-cert".to_owned(), owned(&Variant::from(uri)));
    } else {
        dot1x.insert("system-ca-certs".to_owned(), owned(&Variant::from(true)));
    }
    profile.insert("802-1x".to_owned(), dot1x);
    profile
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn point(flags: i64, wpa: i64, rsn: i64) -> AccessPoint {
        AccessPoint { flags, wpa_flags: wpa, rsn_flags: rsn, ..AccessPoint::default() }
    }

    #[test]
    fn security_reads_as_networkmanager_dmenu_wrote_it() {
        assert_eq!(security(&point(0, 0, 0)), "--");
        assert_eq!(security(&point(1, 0, 0)), "WEP");
        assert_eq!(security(&point(1, 0, nm::SEC_KEY_MGMT_PSK)), "WPA2");
        assert_eq!(security(&point(1, nm::SEC_KEY_MGMT_PSK, nm::SEC_KEY_MGMT_PSK)), "WPA1 WPA2");
        assert_eq!(security(&point(1, 0, nm::SEC_KEY_MGMT_SAE)), "WPA3");
        assert_eq!(security(&point(1, 0, nm::SEC_KEY_MGMT_802_1X)), "802.1X");
        assert_eq!(band(2437), "2.4 GHz");
        assert_eq!(band(5180), "5 GHz");
        assert_eq!(band(6115), "6 GHz");
        assert_eq!(band(0), "");
        assert_eq!(network_detail(5180, "WPA2"), "5 GHz \u{00b7} WPA2");
        assert_eq!(network_detail(2437, "--"), "2.4 GHz \u{00b7} Open");
        assert_eq!(network_detail(0, "WPA3"), "WPA3");
    }

    #[test]
    fn monitor_mode_detection_parses_iw_and_sysfs() {
        let iw_with_monitor = "\
Wiphy phy0
\tSupported interface modes:
\t\t * IBSS
\t\t * managed
\t\t * AP
\t\t * monitor
\tBand 1:
";
        let iw_without_monitor = "\
Wiphy phy1
\tSupported interface modes:
\t\t * managed
\t\t * P2P-client
\tBand 1:
";
        assert!(parse_iw_supports_monitor(iw_with_monitor));
        assert!(!parse_iw_supports_monitor(iw_without_monitor));

        let dir = tempfile::tempdir().unwrap();
        let wlan0 = dir.path().join("wlan0");
        fs::create_dir_all(&wlan0).unwrap();
        fs::write(wlan0.join("type"), "1\n").unwrap();
        assert!(!wifi_is_monitor(dir.path(), "wlan0"));
        fs::write(wlan0.join("type"), "803\n").unwrap();
        assert!(wifi_is_monitor(dir.path(), "wlan0"));
        assert!(!wifi_is_monitor(dir.path(), "missing0"));
    }

    #[test]
    fn new_profile_with_options_sets_autoconnect_password_and_interface() {
        let ap = AccessPoint { ssid: Some(b"CafeNet".to_vec()), ..AccessPoint::default() };
        let dev = Device { interface: "wlan1".to_owned(), ..Device::default() };
        let profile = new_profile_with_options(&ap, &dev, "WPA2", Some("s3cr3tpass"), false);
        assert_eq!(profile["connection"]["interface-name"], OwnedVariant::from(zbus::Str::from("wlan1")));
        assert_eq!(profile["connection"]["autoconnect"], OwnedVariant::from(false));
        assert_eq!(profile["802-11-wireless-security"]["psk"], OwnedVariant::from(zbus::Str::from("s3cr3tpass")));

        let open = new_profile(&ap, &dev, "--");
        assert_eq!(open["connection"]["autoconnect"], OwnedVariant::from(true));
        assert!(!open.contains_key("802-11-wireless-security"));
    }

    #[test]
    fn new_hidden_profile_and_transition_mode_security() {
        let dev = Device { interface: "wlan0".to_owned(), ..Device::default() };
        let hidden = new_hidden_profile("SecretLab", &dev, "WPA2", Some("correct-horse"), true);
        assert_eq!(hidden["802-11-wireless"]["hidden"], OwnedVariant::from(true));
        assert_eq!(hidden["connection"]["id"], OwnedVariant::from(zbus::Str::from("SecretLab")));
        assert_eq!(hidden["802-11-wireless-security"]["key-mgmt"], OwnedVariant::from(zbus::Str::from("wpa-psk")));
        assert!(!hidden["802-11-wireless-security"].contains_key("auth-alg"));

        // WPA2/WPA3 transition AP uses wpa-psk; WPA3-only AP uses sae (never with auth-alg).
        let ap = AccessPoint { ssid: Some(b"Office".to_vec()), ..AccessPoint::default() };
        let transition = new_profile_with_options(&ap, &dev, "WPA2 WPA3", Some("correct-horse"), true);
        assert_eq!(transition["802-11-wireless-security"]["key-mgmt"], OwnedVariant::from(zbus::Str::from("wpa-psk")));
        assert!(!transition["802-11-wireless-security"].contains_key("auth-alg"));

        let wpa3_only = new_profile_with_options(&ap, &dev, "WPA3", Some("correct-horse"), true);
        assert_eq!(wpa3_only["802-11-wireless-security"]["key-mgmt"], OwnedVariant::from(zbus::Str::from("sae")));
        assert!(!wpa3_only["802-11-wireless-security"].contains_key("auth-alg"));

        let open_hidden = new_hidden_profile("OpenSecret", &dev, "--", None, false);
        assert_eq!(open_hidden["802-11-wireless"]["hidden"], OwnedVariant::from(true));
        assert!(!open_hidden.contains_key("802-11-wireless-security"));
    }

    #[test]
    fn recent_timestamp_picks_latest_matching_saved_profile() {
        const MODE_INFRA: i64 = 2;
        let adapter = Device { interface: "wlan0".to_owned(), ..Device::default() };
        let home_ap = AccessPoint {
            ssid: Some(b"HomeNet".to_vec()),
            bssid: "00:11:22:33:44:55".to_owned(),
            mode: MODE_INFRA,
            ..AccessPoint::default()
        };
        let cafe_ap = AccessPoint {
            ssid: Some(b"CafeFree".to_vec()),
            bssid: "00:11:22:33:44:56".to_owned(),
            mode: MODE_INFRA,
            ..AccessPoint::default()
        };
        let make_profile = |id: &str, ssid: &[u8], ts: u64| -> Profile {
            let mut conn = HashMap::new();
            conn.insert("id".to_owned(), OwnedVariant::from(zbus::Str::from(id.to_owned())));
            conn.insert("type".to_owned(), OwnedVariant::from(zbus::Str::from("802-11-wireless")));
            conn.insert("timestamp".to_owned(), OwnedVariant::from(ts));
            let mut wifi = HashMap::new();
            wifi.insert("ssid".to_owned(), owned(&Variant::from(ssid.to_vec())));
            Profile {
                path: format!("/org/freedesktop/NetworkManager/Settings/{id}"),
                settings: HashMap::from([("connection".to_owned(), conn), ("802-11-wireless".to_owned(), wifi)]),
            }
        };
        let profiles = vec![make_profile("home-old", b"HomeNet", 1000), make_profile("home-new", b"HomeNet", 5000)];
        assert_eq!(recent_timestamp(&home_ap, &adapter, &profiles), 5000);
        assert_eq!(recent_timestamp(&cafe_ap, &adapter, &profiles), 0);
    }

    #[test]
    fn extract_secret_reads_psk_and_wep_and_ignores_missing() {
        let psk = HashMap::from([(
            "802-11-wireless-security".to_owned(),
            HashMap::from([("psk".to_owned(), OwnedVariant::from(zbus::Str::from("hunter22")))]),
        )]);
        assert_eq!(extract_secret(&psk), Some("hunter22".to_owned()));

        let wep = HashMap::from([(
            "802-11-wireless-security".to_owned(),
            HashMap::from([("wep-key0".to_owned(), OwnedVariant::from(zbus::Str::from("1234567890")))]),
        )]);
        assert_eq!(extract_secret(&wep), Some("1234567890".to_owned()));

        assert_eq!(extract_secret(&HashMap::new()), None);
    }

    #[test]
    fn new_enterprise_profile_configures_wpa_eap_and_802_1x() {
        let ap = AccessPoint { ssid: Some(b"CorpWifi".to_vec()), ..AccessPoint::default() };
        let dev = Device { interface: "wlan0".to_owned(), ..Device::default() };
        let profile = new_enterprise_profile(&ap, &dev, "peap", "mschapv2", "alice@corp.example", "s3cr3t", None, true);
        assert_eq!(profile["802-11-wireless-security"]["key-mgmt"], OwnedVariant::from(zbus::Str::from("wpa-eap")));
        assert_eq!(profile["802-1x"]["identity"], OwnedVariant::from(zbus::Str::from("alice@corp.example")));
        assert_eq!(profile["802-1x"]["phase2-auth"], OwnedVariant::from(zbus::Str::from("mschapv2")));
        assert_eq!(profile["802-1x"]["password"], OwnedVariant::from(zbus::Str::from("s3cr3t")));
        assert_eq!(profile["802-1x"]["system-ca-certs"], OwnedVariant::from(true));

        let with_ca =
            new_enterprise_profile(&ap, &dev, "ttls", "pap", "bob", "pass", Some("/etc/ssl/certs/corp-ca.pem"), false);
        assert_eq!(with_ca["connection"]["autoconnect"], OwnedVariant::from(false));
        assert!(with_ca["802-1x"].contains_key("ca-cert"));
        assert!(!with_ca["802-1x"].contains_key("system-ca-certs"));
    }
}
