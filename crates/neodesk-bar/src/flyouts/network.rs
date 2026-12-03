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
use std::process::Command;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use zbus::zvariant::{OwnedValue, Value};

use super::frame::{
    self, Action, Anchor, Cells, Column, Flyout, HeaderToggle, Item, KeyHandler, Menu, MenuSpec, Section, cells, label,
};
use crate::dbus::notify::{Notifier, Urgency};
use crate::dbus::{self, CallError};
use crate::log;
use crate::nm::{self, AccessPoint, Active, Device, Event, Nm, Profile};

/// The flyout's layer namespace.
pub const NAME: &str = "wifi-menu";
const TITLE: &str = "Wi-Fi & VPN";
const PLACEHOLDER: &str = "Search Wi-Fi & VPN";
const SYS_NET: &str = "/sys/class/net";
/// Linux `ARPHRD_IEEE80211_RADIOTAP` (/sys/class/net/<iface>/type when in monitor mode).
const ARPHRD_MONITOR: &str = "803";
const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const PKEXEC: &str = "/usr/bin/pkexec";
const IW: &str = "/usr/bin/iw";
const WPA_MIN_LEN: usize = 8;
const WPA_MAX_LEN: usize = 63;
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
/// The table's columns.
pub const COLUMNS: [Column; 5] = [
    Column::dim("type"),
    Column::name("name"),
    Column::dim("detail"),
    Column::dim_end("band"),
    Column::meter("signal"),
];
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

fn network_headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Network"), ("detail", "Security"), ("band", "Band"), ("signal", "Signal")])
}

fn vpn_headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Profile"), ("detail", "Protocol"), ("band", ""), ("signal", "Status")])
}

fn wired_headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Profile"), ("detail", ""), ("band", ""), ("signal", "Status")])
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).map_or_default(|t| t.trim().to_owned())
}

/// Whether `iface` is currently in 802.11 radiotap monitor mode (`/sys/class/net/<iface>/type == 803`).
#[must_use]
pub fn wifi_is_monitor(sys_net: &Path, iface: &str) -> bool {
    read(&sys_net.join(iface).join("type")) == ARPHRD_MONITOR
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

/// Whether the wireless phy backing `iface` supports monitor mode.
#[must_use]
pub fn wifi_supports_monitor(sys_net: &Path, iface: &str) -> bool {
    let phy = read(&sys_net.join(iface).join("phy80211").join("name"));
    if phy.is_empty() {
        return false;
    }
    Command::new(IW)
        .args(["phy", &phy, "info"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| parse_iw_supports_monitor(&String::from_utf8_lossy(&o.stdout)))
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
        .map(|cfg| cfg.network.default_wifi_interface)
        .unwrap_or_default()
}

/// Save `iface` as `[network] default_wifi_interface` in `config.toml`.
fn save_default_interface(iface: &str) -> Result<(), String> {
    let dirs = neodesk_core::paths::resolve().map_err(|e| e.to_string())?;
    let path = dirs.config_file();
    let mut cfg = neodesk_core::config::load(&path).unwrap_or_default();
    iface.clone_into(&mut cfg.network.default_wifi_interface);
    neodesk_core::config::write(&cfg, &path).map_err(|e| e.to_string())
}

/// Read a PSK or WEP passphrase out of a `GetSecrets` response map.
#[must_use]
pub fn extract_secret(secrets: &nm::Settings) -> Option<String> {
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
    dropdown.update_property(&[gtk4::accessible::Property::Label("Wi-Fi interface")]);
    row.append(&lbl);
    row.append(&dropdown);
    card.append(&row);
    Some(dropdown)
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
                }
            }),
            spawn: Rc::new(|argv| {
                if let Err(err) = neodesk_core::launching::spawn_here(argv) {
                    log::warn(&format!("{} could not be started: {err}", argv.join(" ")));
                }
            }),
            internal: internal_links(Path::new(SYS_NET)),
            installed: Rc::new(installed),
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
    listener: Cell<Option<u64>>,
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
        let initial_iface = client.preferred_wifi_adapter(&default_iface).map(|d| d.interface).unwrap_or(default_iface);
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
            listener: Cell::new(None),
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
        let mut vpn = Section::new("VPN", Some(vpn_headers()));
        let vpns: Vec<Profile> = connections.iter().filter(|c| c.is_type(VPN_SETTING)).cloned().collect();
        let wireguards: Vec<Profile> = connections.iter().filter(|c| c.is_type(WIREGUARD_SETTING)).cloned().collect();
        for (kind, group) in [("VPN", &vpns), ("WireGuard", &wireguards)] {
            for (connection, name) in group.iter().zip(unique_names(group)) {
                let on = active_uuids.contains(&connection.uuid());
                let detail = connection.vpn_service().map_or_default(|service| {
                    let short = service.rsplit('.').next().unwrap_or("").to_owned();
                    VPN_TYPES.iter().find(|(k, _)| *k == short).map_or(short, |(_, v)| (*v).to_owned())
                });
                let row = cells(&[
                    ("type", kind),
                    ("name", &name),
                    ("detail", if detail.is_empty() { "WireGuard" } else { &detail }),
                    ("band", ""),
                    ("signal", if on { "Connected" } else { "" }),
                ]);
                vpn.items.push(Item::new(row, Some(self.toggle_profile(connection, &active))).active(on));
            }
        }
        let others = self.others(&connections, &active);
        if vpn.items.is_empty() {
            vpn.headers = None;
            let settings =
                others.iter().find(|o| o.label.starts_with("Network settings")).map(|o| Rc::clone(&o.action));
            vpn.items.push(Item::new(label("No VPN profiles yet: add or import one…"), settings));
        }
        sections.push(vpn);
        let wired_profiles: Vec<Profile> =
            connections.iter().filter(|c| c.is_type(WIRED_SETTING) && !self.is_internal(c)).cloned().collect();
        if !wired_profiles.is_empty() {
            let mut wired = Section::new("WIRED", Some(wired_headers()));
            for (connection, name) in wired_profiles.iter().zip(unique_names(&wired_profiles)) {
                let on = active_uuids.contains(&connection.uuid());
                let row = cells(&[
                    ("type", "Ethernet"),
                    ("name", &name),
                    ("detail", ""),
                    ("band", ""),
                    ("signal", if on { "Connected" } else { "" }),
                ]);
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
        let selected = self.current_adapter().map(|d| d.interface).unwrap_or_default();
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
            let row =
                cells(&[("type", "Adapter"), ("name", &iface), ("detail", &detail), ("band", ""), ("signal", tag)]);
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
        let mut section = Section::new(&title, Some(network_headers()));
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
            let type_label = if multi { format!("Wi-Fi ({})", adapter.interface) } else { "Wi-Fi".to_owned() };
            for (on, _ts, point) in &rows {
                let name = point.name();
                let sec = security(point);
                let row = cells(&[
                    ("type", &type_label),
                    ("name", if name.is_empty() { "(hidden network)" } else { &name }),
                    ("detail", if sec == "--" { "Open" } else { &sec }),
                    ("band", band(point.frequency)),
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
            section.headers = None;
            section.items.push(Item::new(label("No networks found (Wi-Fi off or out of range)"), None));
        }
        section
    }

    /// The ACTIONS rows, in wifi-menu's order.
    fn others(&self, connections: &[Profile], active: &[Active]) -> Vec<Other> {
        let client = &self.0.client;
        let wifi_on = client.manager_flag("WirelessEnabled");
        let networking_on = client.manager_flag("NetworkingEnabled");
        let modems = (self.0.desktop.installed)("ModemManager");
        let mut others: Vec<Other> = self
            .unheaded_profiles(connections, active, modems)
            .into_iter()
            .map(|(label, action)| Other { order: OTHER_PROFILES, label, action })
            .collect();
        others.push(if wifi_on {
            Other { order: 6.0, label: "Turn Wi-Fi off".into(), action: self.act(|f| f.set_wifi(false)) }
        } else {
            Other { order: 0.0, label: "Turn Wi-Fi on".into(), action: self.act(|f| f.set_wifi(true)) }
        });
        if !networking_on {
            // turning networking off would cut every connection, VPN included: not offered
            others.push(Other {
                order: 0.0,
                label: "Turn networking on".into(),
                action: self.act(NetworkFlyout::networking_on),
            });
        }
        others.push(Other {
            order: 4.0,
            label: "Network settings…".into(),
            action: Rc::new(|| frame::open_settings("network")),
        });
        others.push(Other {
            order: 5.0,
            label: "Forget a saved connection…".into(),
            action: self.act(NetworkFlyout::forget),
        });
        if wifi_on {
            others.push(Other {
                order: 1.0,
                label: "Rescan Wi-Fi networks".into(),
                action: self.act(NetworkFlyout::rescan),
            });
            others.push(Other {
                order: 2.0,
                label: "Show current Wi-Fi password".into(),
                action: self.act(NetworkFlyout::show_password),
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
        let saved = connections.to_vec();
        others.push(Other {
            order: 3.0,
            label: "Saved connections…".into(),
            action: self.act(move |f| f.saved(&saved, modems)),
        });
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
        let hotspots: Vec<Profile> = connections.iter().filter(|c| is_hotspot(c)).cloned().collect();
        for (connection, name) in hotspots.iter().zip(unique_names(&hotspots)) {
            let ssid = connection.wireless_ssid().map_or_default(|s| nm::ssid_to_utf8(&s));
            rows.push((format!("{name} '{ssid}':Hotspot"), self.toggle_profile(connection, active)));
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
                Event::AccessPoints(device) => Some(device) == adapter.as_ref(),
                Event::Device(device, props) => {
                    Some(device) == adapter.as_ref() && props.iter().any(|p| p == "ActiveAccessPoint")
                }
                Event::DeviceState(..) | Event::AccessPoint(..) => false, // as the Python flyout: no row follows a signal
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
        let (weak_client, path, watching, waiting) =
            (Rc::downgrade(client), device.path.clone(), Rc::clone(&key), Rc::clone(&timer));
        key.set(Some(client.listen(Rc::new(move |event| {
            if let Event::DeviceState(changed, new, _old, _reason) = event
                && *changed == path
                && *new == nm::DEVICE_STATE_ACTIVATED
            {
                if let Some(source) = waiting.borrow_mut().take() {
                    source.remove();
                }
                if let (Some(client), Some(key)) = (weak_client.upgrade(), watching.take()) {
                    client.unlisten(key);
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

    /// Prompt for password, auto-connect (on by default) and Wi-Fi interface before disconnecting the current network.
    fn new_network(&self, point: &AccessPoint, adapter: &Device) {
        let sec = security(point);
        if sec.contains("802.1X") {
            self.say("802.1X networks are not supported", "Add the connection in Network settings first", true);
            return;
        }
        self.prompt_connect(point, adapter.clone(), &sec);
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
        let subtitle_text = if secured { format!("Security: {sec}") } else { "Open network".to_owned() };
        let subtitle = gtk4::Label::builder().label(&subtitle_text).xalign(0.0).build();
        subtitle.add_css_class("setting-detail");
        card.append(&subtitle);

        let password_entry = secured.then(|| {
            let entry = gtk4::PasswordEntry::builder().show_peek_icon(true).hexpand(true).build();
            entry.set_placeholder_text(Some("Wi-Fi password"));
            entry.update_property(&[gtk4::accessible::Property::Label(&format!("Password for {ssid}"))]);
            card.append(&entry);
            entry
        });

        let autoconnect = gtk4::CheckButton::with_label("Connect automatically");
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

    fn show_password(&self) {
        let Some(adapter) = self.current_adapter() else {
            self.say("No Wi-Fi adapter found", "", true);
            return;
        };
        let active = self.0.client.active_connections();
        let connections = self.0.client.connections();
        let found = access_points(&self.0.client, &adapter, &active, &connections);
        let Some(active_conn) = found.active_connection else {
            self.say("Not connected to a Wi-Fi network", "", true);
            return;
        };
        let ssid = found.active.map_or_else(|| active_conn.id.clone(), |p| p.name());
        let iface = adapter.interface;
        let profile_path = active_conn.connection;
        let flyout = self.clone();
        dbus::spawn(async move {
            let secret = match flyout.0.client.get_secrets(&profile_path, "802-11-wireless-security").await {
                Ok(secrets) => Ok(extract_secret(&secrets)),
                Err(err) => Err(err.message),
            };
            flyout.open_password_card(&ssid, &iface, secret);
        });
    }

    fn open_password_card(&self, ssid: &str, iface: &str, secret: Result<Option<String>, String>) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("panel");
        card.add_css_class("overlay-card");
        let heading = gtk4::Label::builder().label("Wi-Fi Password").xalign(0.0).build();
        heading.add_css_class("title");
        card.append(&heading);
        let sub = gtk4::Label::builder().label(format!("{ssid} · {iface}")).xalign(0.0).build();
        sub.add_css_class("setting-detail");
        card.append(&sub);

        let (secret_text, copyable) = match secret {
            Ok(Some(pw)) => (pw, true),
            Ok(None) => ("Open network (no password)".to_owned(), false),
            Err(msg) => (format!("Could not read password: {msg}"), false),
        };
        let box_label = gtk4::Label::builder().label(&secret_text).xalign(0.0).selectable(true).wrap(true).build();
        box_label.add_css_class("secret-box");
        card.append(&box_label);

        let buttons =
            gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).halign(gtk4::Align::End).build();
        if copyable {
            let copy_btn = gtk4::Button::with_label("Copy password");
            copy_btn.add_css_class("pill");
            copy_btn.add_css_class("primary");
            let pw_copy = secret_text.clone();
            copy_btn.connect_clicked(move |btn| {
                let _ = neodesk_core::launching::copy_text(&pw_copy);
                btn.set_label("Copied");
            });
            buttons.append(&copy_btn);
        }
        let close_btn = gtk4::Button::with_label("Close");
        close_btn.add_css_class("pill");
        buttons.append(&close_btn);
        card.append(&buttons);

        let overlay = Flyout::new(&format!("{NAME}-password"), self.0.anchor.clone(), frame::Align::Center, true);
        let closer = overlay.clone();
        close_btn.connect_clicked(move |_| closer.close(None));
        self.0.overlay.replace(Some(overlay.clone()));
        overlay.open_centered(card.upcast_ref(), None, Some(close_btn.upcast_ref()));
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

    /// The profiles listed under no heading (Wi-Fi networks, bridges); choosing one activates it, as before.
    fn saved(&self, connections: &[Profile], modems: bool) {
        let mut listed = vec![VPN_SETTING, WIREGUARD_SETTING, WIRED_SETTING, BLUETOOTH_SETTING, VLAN_SETTING];
        if modems {
            listed.push(GSM_SETTING); // mobile broadband profiles have their own rows only while ModemManager is installed
        }
        let saved: Vec<Profile> =
            connections.iter().filter(|c| !listed.iter().any(|t| c.is_type(t)) && !is_hotspot(c)).cloned().collect();
        // networkmanager-dmenu listed these as never active, so choosing one always activates it
        let then: Then = Rc::new(|f: &NetworkFlyout, c: &Profile| f.activate(c, None, None, &c.id()));
        self.choose("Saved connections", "SAVED CONNECTIONS", &saved, &then);
    }

    /// Choose a saved profile, confirm, and delete it (never the machine's internal links: see WIRED).
    fn forget(&self) {
        let forgettable: Vec<Profile> =
            self.0.client.connections().into_iter().filter(|c| !self.is_internal(c)).collect();
        let then: Then = Rc::new(|f: &NetworkFlyout, c: &Profile| f.confirm_delete(c));
        self.choose("Forget a saved connection", "CHOOSE CONNECTION TO DELETE", &forgettable, &then);
    }

    fn confirm_delete(&self, connection: &Profile) {
        let name = unique_names(std::slice::from_ref(connection)).remove(0);
        let doomed = connection.clone();
        let items = vec![
            Item::new(label("No"), Some(Rc::new(|| {}))).key("no"),
            Item::new(label("Yes"), Some(self.act(move |f| f.delete(&doomed)))).key("yes"),
        ];
        let section = Section { title: format!("DELETE '{}'?", name.to_uppercase()), headers: None, items };
        let menu = Menu::new(
            NAME,
            self.0.anchor.clone(),
            MenuSpec::new(&format!("Delete '{name}'?"), "", &COLUMNS, vec![section]),
        );
        self.0.follow_up.replace(Some(menu.clone()));
        menu.open();
    }

    fn delete(&self, connection: &Profile) {
        let (flyout, path, name) = (self.clone(), connection.path.clone(), connection.id());
        dbus::spawn(async move {
            let result: Result<(), CallError> = flyout.0.client.delete(&path).await;
            match result {
                Err(err) => flyout.say(&format!("Problem deleting {name}: {}", err.message), "", true),
                Ok(()) => flyout.say(&format!("Deleted {name}"), "", false),
            }
        });
    }
}

fn owned(value: &Value<'_>) -> OwnedValue {
    value.try_to_owned().unwrap_or_else(|_| OwnedValue::from(false))
}

/// A profile for a network not saved before, with default auto-connect enabled and no embedded password.
#[must_use]
pub fn new_profile(point: &AccessPoint, adapter: &Device, sec: &str) -> HashMap<String, HashMap<String, OwnedValue>> {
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
) -> HashMap<String, HashMap<String, OwnedValue>> {
    let text = |s: &str| owned(&Value::from(s.to_owned()));
    let mut profile = HashMap::new();
    profile.insert(
        "connection".to_owned(),
        HashMap::from([
            ("id".to_owned(), text(&point.name())),
            ("uuid".to_owned(), text(&glib::uuid_string_random())),
            ("type".to_owned(), text("802-11-wireless")),
            ("autoconnect".to_owned(), owned(&Value::from(autoconnect))),
            ("interface-name".to_owned(), text(&adapter.interface)),
        ]),
    );
    let mut wireless = HashMap::from([("mode".to_owned(), text("infrastructure"))]);
    if let Some(ssid) = &point.ssid {
        wireless.insert("ssid".to_owned(), owned(&Value::from(ssid.clone())));
    }
    if let Some(mac) = nm::hwaddr_aton(&adapter.permanent_hw_address) {
        wireless.insert("mac-address".to_owned(), owned(&Value::from(mac)));
    }
    profile.insert("802-11-wireless".to_owned(), wireless);
    for config in ["ipv4", "ipv6"] {
        profile.insert(config.to_owned(), HashMap::from([("method".to_owned(), text("auto"))]));
    }
    if sec != "--" {
        let mut secured = HashMap::new();
        if sec.contains("WPA") {
            secured.insert("key-mgmt".to_owned(), text(if sec.contains("WPA3") { "sae" } else { "wpa-psk" }));
            secured.insert("auth-alg".to_owned(), text("open"));
            if let Some(pw) = password.filter(|p| !p.is_empty()) {
                secured.insert("psk".to_owned(), text(pw));
            }
        } else if sec.contains("WEP") {
            secured.insert("key-mgmt".to_owned(), text("None"));
            secured.insert("wep-key-type".to_owned(), owned(&Value::U32(2))); // NM_WEP_KEY_TYPE_PASSPHRASE
            if let Some(pw) = password.filter(|p| !p.is_empty()) {
                secured.insert("wep-key0".to_owned(), text(pw));
            }
        }
        profile.insert("802-11-wireless-security".to_owned(), secured);
    }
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
        assert_eq!(profile["connection"]["interface-name"], OwnedValue::from(zbus::zvariant::Str::from("wlan1")));
        assert_eq!(profile["connection"]["autoconnect"], OwnedValue::from(false));
        assert_eq!(
            profile["802-11-wireless-security"]["psk"],
            OwnedValue::from(zbus::zvariant::Str::from("s3cr3tpass"))
        );

        let open = new_profile(&ap, &dev, "--");
        assert_eq!(open["connection"]["autoconnect"], OwnedValue::from(true));
        assert!(!open.contains_key("802-11-wireless-security"));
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
            conn.insert("id".to_owned(), OwnedValue::from(zbus::zvariant::Str::from(id.to_owned())));
            conn.insert("type".to_owned(), OwnedValue::from(zbus::zvariant::Str::from("802-11-wireless")));
            conn.insert("timestamp".to_owned(), OwnedValue::from(ts));
            let mut wifi = HashMap::new();
            wifi.insert("ssid".to_owned(), owned(&Value::from(ssid.to_vec())));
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
            HashMap::from([("psk".to_owned(), OwnedValue::from(zbus::zvariant::Str::from("hunter22")))]),
        )]);
        assert_eq!(extract_secret(&psk), Some("hunter22".to_owned()));

        let wep = HashMap::from([(
            "802-11-wireless-security".to_owned(),
            HashMap::from([("wep-key0".to_owned(), OwnedValue::from(zbus::zvariant::Str::from("1234567890")))]),
        )]);
        assert_eq!(extract_secret(&wep), Some("1234567890".to_owned()));

        assert_eq!(extract_secret(&HashMap::new()), None);
    }
}
