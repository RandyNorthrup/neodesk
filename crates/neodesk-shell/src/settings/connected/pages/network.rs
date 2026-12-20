// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Network page: Wi-Fi, wired, VPN and login pages; per-connection addressing, privacy and proxy
//! (`neodesk.settings.pages.network`).

use std::cell::RefCell;
use std::rc::Rc;

use neodesk_core::config::Value as ConfigValue;

use crate::settings::connected::backends::ipaddr::{IPV4, IPV6};
use crate::settings::connected::backends::network::{Details, IpConfig, ManualIp, NetworkService, PORTAL_PAGE};
use crate::settings::context::Desktop;
use crate::settings::controls::build::{NOTHING_HERE, action, choice, info, rows, text, toggle};
use crate::settings::controls::{Options, PageSpec, Res, Row, RowAction, Section, SettingError, get, options, set};

/// IPv4's methods.
pub const IP4_METHODS: [(&str, &str); 3] =
    [("auto", "Automatic (DHCP)"), ("manual", "Fixed address"), ("disabled", "Off")];
/// IPv6's methods.
pub const IP6_METHODS: [(&str, &str); 3] = [("auto", "Automatic"), ("manual", "Fixed address"), ("disabled", "Off")];
/// The Metered menu.
pub const METERED_LABELS: [(&str, &str); 3] =
    [("unknown", "Decide automatically"), ("yes", "Metered"), ("no", "Not metered")];
/// Network profile (firewall zone) choices for the active connection (Basic tab).
pub const ACTIVE_PROFILE_LABELS: [(&str, &str); 2] =
    [("public", "Public (Untrusted — blocks LAN discovery)"), ("home", "Private (Home / Work — trusted LAN)")];
/// Network profile (firewall zone) choices for any saved connection (Advanced tab).
pub const ZONE_LABELS: [(&str, &str); 3] =
    [("", "Default (Public)"), ("public", "Public (Untrusted)"), ("home", "Private (Home / Work)")];
/// The hardware address menu.
pub const MAC_LABELS: [(&str, &str); 4] = [
    ("", "NetworkManager's default"),
    ("permanent", "The adapter's own"),
    ("stable", "A fixed random one for this network"),
    ("random", "A new random one each time"),
];
/// What the page says without NetworkManager.
pub const SERVICE_MISSING: &str = "NetworkManager is not running (systemctl start NetworkManager)";
const ICON: &str = "network-wireless-symbolic";

/// Opens a page in the browser (`launching.open_target`; tests record).
pub type Opener = Rc<dyn Fn(&str) -> std::io::Result<()>>;

/// The real opener: `gio open` in a scope of its own.
#[must_use]
pub fn opener() -> Opener {
    Rc::new(|target| neodesk_core::launching::open_target(target, &mut neodesk_core::launching::spawn_here))
}

/// What the Advanced section shows while no connection is chosen.
#[must_use]
pub fn no_selection() -> Details {
    Details {
        autoconnect: false,
        metered: "unknown".to_owned(),
        zone: String::new(),
        mac_policy: String::new(),
        proxy: String::new(),
        ip4: IpConfig::new("auto"),
        ip6: IpConfig::new("auto"),
    }
}

/// `address/prefix, gateway, dns dns …` as typed (gateway and DNS optional).
#[must_use]
pub fn parse_fixed(text: &str) -> ManualIp {
    let parts: Vec<&str> = text.split(',').map(neodesk_core::pyrepr::strip).collect();
    ManualIp {
        address: parts[0].to_owned(),
        gateway: parts.get(1).map_or_default(|g| (*g).to_owned()),
        dns: parts.get(2..).map_or_default(|rest| rest.join(" ")),
    }
}

/// The inverse of [`parse_fixed`].
#[must_use]
pub fn format_fixed(manual: Option<&ManualIp>) -> String {
    let Some(manual) = manual else { return String::new() };
    let mut parts: Vec<&str> = vec![manual.address.as_str(), manual.gateway.as_str()];
    parts.extend(neodesk_core::pyrepr::split_whitespace(&manual.dns));
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
}

/// The page's settings and their backend (None: NetworkManager is not running).
pub struct NetworkPage {
    backend: Option<Rc<dyn NetworkService>>,
    open: Opener,
    desktop: Option<Rc<Desktop>>,
    selected: RefCell<String>,
    hidden_ssid: RefCell<String>,
    revealed_password: RefCell<Option<(String, String)>>,
    speed_status: Rc<RefCell<String>>,
}

impl NetworkPage {
    /// Bind the page; `open` opens the login page.
    #[must_use]
    pub fn new(backend: Option<Rc<dyn NetworkService>>, open: Opener) -> Rc<Self> {
        let initial_selected = backend.as_ref().and_then(|b| b.active_summary().map(|s| s.uuid)).unwrap_or_default();
        Rc::new(Self {
            backend,
            open,
            desktop: None,
            selected: RefCell::new(initial_selected),
            hidden_ssid: RefCell::new(String::new()),
            revealed_password: RefCell::new(None),
            speed_status: Rc::new(RefCell::new("Not tested yet".to_owned())),
        })
    }

    /// Bind the page with `desktop` so `[network] default_wifi_interface` can be read and saved.
    #[must_use]
    pub fn with_desktop(backend: Option<Rc<dyn NetworkService>>, open: Opener, desktop: Rc<Desktop>) -> Rc<Self> {
        let initial_selected = backend.as_ref().and_then(|b| b.active_summary().map(|s| s.uuid)).unwrap_or_default();
        Rc::new(Self {
            backend,
            open,
            desktop: Some(desktop),
            selected: RefCell::new(initial_selected),
            hidden_ssid: RefCell::new(String::new()),
            revealed_password: RefCell::new(None),
            speed_status: Rc::new(RefCell::new("Not tested yet".to_owned())),
        })
    }

    /// The backend (the full page is only built when it exists).
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn service(&self) -> Res<Rc<dyn NetworkService>> {
        self.backend.clone().ok_or_else(|| SettingError::new(SERVICE_MISSING))
    }

    /// Networks in range with what can be done with each.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn network_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        let mut found = Vec::new();
        for network in service.networks() {
            let ssid = network.ssid.clone();
            let plain = |label: &str| {
                let (service, ssid) = (Rc::clone(&service), ssid.clone());
                RowAction::new(label, move || service.connect_wifi(&ssid, "", false))
            };
            let forget = {
                let (service, ssid) = (Rc::clone(&service), ssid.clone());
                RowAction::new("Forget", move || service.forget(&ssid)).destructive()
            };
            let (detail, actions) = if network.active {
                ("Connected".to_owned(), vec![forget])
            } else if network.saved {
                (format!("Saved · {}%", network.strength), vec![plain("Connect"), forget])
            } else if network.secured {
                let (service, ssid) = (Rc::clone(&service), ssid.clone());
                let connect = RowAction::with_text("Connect", "Password", move |password| {
                    service.connect_wifi(&ssid, &password, false)
                })
                .secret();
                (format!("Secured · {}%", network.strength), vec![connect])
            } else {
                (format!("Open · {}%", network.strength), vec![plain("Connect")])
            };
            let icon =
                if network.secured { "network-wireless-encrypted-symbolic" } else { "network-wireless-symbolic" };
            found.push(Row::new(&network.ssid, &detail, actions, icon));
        }
        Ok(found)
    }

    /// Wired adapters.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn wired_rows(&self) -> Res<Vec<Row>> {
        Ok(self
            .service()?
            .wired()
            .iter()
            .map(|(iface, state)| Row::new(iface, state, Vec::new(), "network-wired-symbolic"))
            .collect())
    }

    /// VPN connections with Connect/Disconnect.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn vpn_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        Ok(service
            .vpns()
            .into_iter()
            .map(|vpn| {
                let (service, uuid) = (Rc::clone(&service), vpn.uuid.clone());
                let toggle =
                    RowAction::new(if vpn.active { "Disconnect" } else { "Connect" }, move || service.toggle(&uuid));
                let detail = if vpn.active { "Connected" } else { "Not connected" };
                Row::new(&vpn.name, detail, vec![toggle], "network-vpn-symbolic")
            })
            .collect())
    }

    /// Open the network's login page in the browser.
    ///
    /// # Errors
    /// The browser cannot be started (the Python page let that error through), or NetworkManager is not running.
    pub fn open_portal(&self) -> Res<String> {
        (self.open)(PORTAL_PAGE).map_err(|err| SettingError(format!("the login page could not be opened: {err}")))?;
        Ok(if self.service()?.portal() {
            "Opened the login page".to_owned()
        } else {
            "No login page detected; opened a test page anyway".to_owned()
        })
    }

    /// Saved connections to edit.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn connections(&self) -> Res<Options> {
        let mut found = options(&[("", "Choose a connection")]);
        found.extend(self.service()?.profiles().into_iter().map(|p| (p.uuid, p.name)));
        Ok(found)
    }

    fn uuid(&self) -> Res<String> {
        let selected = self.selected.borrow().clone();
        if selected.is_empty() {
            return Err(SettingError::new("choose a connection first"));
        }
        Ok(selected)
    }

    /// The selected connection's settings (defaults while none is chosen).
    ///
    /// # Errors
    /// The connection no longer exists, or NetworkManager is not running.
    pub fn details(&self) -> Res<Details> {
        let selected = self.selected.borrow().clone();
        if selected.is_empty() { Ok(no_selection()) } else { self.service()?.details(&selected) }
    }

    fn ip(&self, family: u8) -> Res<IpConfig> {
        let details = self.details()?;
        Ok(if family == IPV4 { details.ip4 } else { details.ip6 })
    }

    fn set_ip_method(&self, family: u8, method: &str) -> Res<()> {
        if method == "manual" {
            return Err(SettingError::new("type the fixed address below to switch to it"));
        }
        self.service()?.set_ip(&self.uuid()?, family, method, None)
    }

    fn set_fixed(&self, family: u8, text: &str) -> Res<()> {
        if neodesk_core::pyrepr::strip(text).is_empty() {
            return self.service()?.set_ip(&self.uuid()?, family, "auto", None);
        }
        self.service()?.set_ip(&self.uuid()?, family, "manual", Some(parse_fixed(text)))
    }

    fn join_hidden(&self, password: &str) -> Res<String> {
        let ssid = self.hidden_ssid.borrow().clone();
        if ssid.is_empty() {
            return Err(SettingError::new("type the hidden network's name first"));
        }
        self.service()?.connect_wifi(&ssid, password, true)
    }

    /// The Join row for the hidden network.
    #[must_use]
    pub fn hidden_rows(self: &Rc<Self>) -> Vec<Row> {
        let page = Rc::clone(self);
        let join =
            RowAction::with_text("Join", "Password (empty if open)", move |password| page.join_hidden(&password))
                .secret();
        let ssid = self.hidden_ssid.borrow().clone();
        vec![Row::new(if ssid.is_empty() { "Type its name above" } else { &ssid }, "", vec![join], "")]
    }

    fn import_vpn(&self, path: &str) -> Res<()> {
        if !neodesk_core::pyrepr::strip(path).is_empty() {
            self.service()?.import_vpn(path)?;
        }
        Ok(())
    }

    /// Options for `[network] default_wifi_interface`: Automatic plus every Wi-Fi adapter.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn wifi_interface_options(&self) -> Res<Options> {
        let mut found = options(&[("", "Automatic")]);
        for adapter in self.service()?.wifi_adapters() {
            found.push((adapter.interface.clone(), adapter.interface));
        }
        let current = self.default_wifi_interface()?;
        if !current.is_empty() && !found.iter().any(|(v, _)| *v == current) {
            found.push((current.clone(), format!("{current} (disconnected)")));
        }
        Ok(found)
    }

    /// Read `[network] default_wifi_interface` (empty when unset or no desktop config).
    ///
    /// # Errors
    /// The config file is invalid.
    pub fn default_wifi_interface(&self) -> Res<String> {
        match &self.desktop {
            Some(desktop) => Ok(desktop.load()?.network.default_wifi_interface),
            None => Ok(String::new()),
        }
    }

    /// Save `[network] default_wifi_interface`.
    ///
    /// # Errors
    /// The config file cannot be saved.
    pub fn set_default_wifi_interface(&self, iface: &str) -> Res<()> {
        let Some(desktop) = &self.desktop else {
            return Ok(());
        };
        desktop.set_config("network", "default_wifi_interface", &ConfigValue::Str(iface.to_owned()))
    }

    /// Monitor-mode rows for Wi-Fi adapters that support 802.11 monitor mode.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn monitor_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        let mut found = Vec::new();
        for adapter in service.wifi_adapters() {
            if !adapter.supports_monitor {
                continue;
            }
            let svc = Rc::clone(&service);
            let iface = adapter.interface.clone();
            let next = !adapter.monitor_active;
            let btn_label = if adapter.monitor_active { "Disable monitor mode" } else { "Enable monitor mode" };
            let detail = if adapter.monitor_active { "Monitor mode" } else { "Managed" };
            let toggle_action = RowAction::new(btn_label, move || svc.set_monitor_mode(&iface, next));
            found.push(Row::new(&adapter.interface, detail, vec![toggle_action], "network-wireless-symbolic"));
        }
        Ok(found)
    }

    /// Copy the selected saved connection's Wi-Fi password to the clipboard.
    ///
    /// # Errors
    /// No connection selected, NetworkManager refused, or clipboard copy failed.
    pub fn copy_saved_password(&self) -> Res<String> {
        let uuid = self.uuid()?;
        match self.service()?.connection_password(&uuid)? {
            Some(password) => {
                neodesk_core::launching::copy_text(&password)
                    .map_err(|err| SettingError(format!("could not copy password: {err}")))?;
                Ok("Wi-Fi password copied to clipboard".to_owned())
            }
            None => Ok("No saved Wi-Fi password for this connection".to_owned()),
        }
    }

    /// Live active-connection summary line.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn active_network_text(&self) -> Res<String> {
        Ok(self.service()?.active_summary().map_or_else(|| "Not connected".to_owned(), |s| s.summary_line))
    }

    /// Live IPv4 / Gateway / DNS line for the active connection.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn active_addressing_text(&self) -> Res<String> {
        Ok(self.service()?.active_summary().map_or_else(|| "—".to_owned(), |s| s.addressing_line))
    }

    /// Active connection's Private (`"home"`) vs Public (`"public"`) profile.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn active_profile_zone(&self) -> Res<String> {
        Ok(self.service()?.active_summary().map_or_else(|| "public".to_owned(), |s| s.zone))
    }

    /// Switch the active connection between Private (`"home"`) and Public (`"public"`).
    ///
    /// # Errors
    /// Not connected or NetworkManager refused.
    pub fn set_active_profile_zone(&self, zone: &str) -> Res<()> {
        let summary =
            self.service()?.active_summary().ok_or_else(|| SettingError::new("not connected to a network"))?;
        self.service()?.set_zone(&summary.uuid, zone)
    }

    /// Current display text for the active Wi-Fi connection's password (masked until revealed).
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn active_wifi_password_text(&self) -> Res<String> {
        let Some(summary) = self.service()?.active_summary() else {
            return Ok("Not connected".to_owned());
        };
        if !summary.is_wifi {
            return Ok("Wired connection (no Wi-Fi password)".to_owned());
        }
        if let Some((uuid, pw)) = self.revealed_password.borrow().as_ref()
            && *uuid == summary.uuid
        {
            return Ok(pw.clone());
        }
        Ok("Hidden — click Show Wi-Fi password below".to_owned())
    }

    /// Toggle showing or hiding the active Wi-Fi connection's password inline.
    ///
    /// # Errors
    /// Not connected to Wi-Fi or NetworkManager refused `GetSecrets`.
    pub fn toggle_active_wifi_password(&self) -> Res<String> {
        let summary = self
            .service()?
            .active_summary()
            .filter(|s| s.is_wifi)
            .ok_or_else(|| SettingError::new("not connected to a Wi-Fi network"))?;
        let currently_shown = self.revealed_password.borrow().as_ref().is_some_and(|(u, _)| *u == summary.uuid);
        if currently_shown {
            self.revealed_password.replace(None);
            return Ok("Wi-Fi password hidden".to_owned());
        }
        if let Some(pw) = self.service()?.connection_password(&summary.uuid)? {
            self.revealed_password.replace(Some((summary.uuid, pw)));
            Ok("Wi-Fi password shown above".to_owned())
        } else {
            self.revealed_password.replace(Some((summary.uuid, "Open network (no password)".to_owned())));
            Ok("Open network (no password)".to_owned())
        }
    }

    /// Copy the active Wi-Fi connection's password directly to the clipboard.
    ///
    /// # Errors
    /// Not connected to Wi-Fi, NetworkManager refused, or clipboard copy failed.
    pub fn copy_active_wifi_password(&self) -> Res<String> {
        let summary = self
            .service()?
            .active_summary()
            .filter(|s| s.is_wifi)
            .ok_or_else(|| SettingError::new("not connected to a Wi-Fi network"))?;
        match self.service()?.connection_password(&summary.uuid)? {
            Some(password) => {
                neodesk_core::launching::copy_text(&password)
                    .map_err(|err| SettingError(format!("could not copy password: {err}")))?;
                Ok("Wi-Fi password copied to clipboard".to_owned())
            }
            None => Ok("No saved Wi-Fi password for this connection".to_owned()),
        }
    }

    /// Start an asynchronous Internet speed test and stream progress into the Basic page's info row.
    ///
    /// # Errors
    /// Speed test service is unavailable.
    pub fn run_speed_test(&self) -> Res<String> {
        self.speed_status.replace("Starting speed test…".to_owned());
        let slot = Rc::clone(&self.speed_status);
        let on_update: Rc<dyn Fn(String)> = Rc::new(move |text| {
            slot.replace(text);
        });
        self.service()?.start_speed_test(on_update)
    }

    /// Current Wi-Fi Hotspot status line.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn hotspot_status_text(&self) -> Res<String> {
        Ok(match self.service()?.active_hotspot_name() {
            Some(ssid) => format!("Active — broadcasting '{ssid}' (open bar Wi-Fi menu for QR code)"),
            None => "Off — share this computer's Internet connection over Wi-Fi".to_owned(),
        })
    }

    /// Start or stop NeoDesk's shared Wi-Fi Hotspot.
    ///
    /// # Errors
    /// No Wi-Fi adapter available or NetworkManager refused.
    pub fn toggle_hotspot(&self) -> Res<String> {
        self.service()?.toggle_hotspot()
    }

    /// Basic settings.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let p = || Rc::clone(self);
        let (on, switch, networks, wired, vpns, portal) = (p(), p(), p(), p(), p(), p());
        let (active_net, active_addr, prof_get, prof_set) = (p(), p(), p(), p());
        let (pw_info, pw_toggle, pw_copy, speed_info, speed_run) = (p(), p(), p(), p(), p());
        let (hs_info, hs_toggle) = (p(), p());
        vec![
            Section::new(
                "Current connection",
                vec![
                    info("Active network", get(move || active_net.active_network_text())),
                    info("IP & DNS", get(move || active_addr.active_addressing_text())),
                    choice(
                        "Network profile",
                        get(|| Ok(options(&ACTIVE_PROFILE_LABELS))),
                        get(move || prof_get.active_profile_zone()),
                        set(move |v: String| prof_set.set_active_profile_zone(&v)),
                        "Controls firewalld zone: Public blocks inbound LAN traffic; Private allows home sharing & printers",
                    ),
                    info("Wi-Fi password", get(move || pw_info.active_wifi_password_text())),
                    action(
                        "Show Wi-Fi password",
                        get(move || pw_toggle.toggle_active_wifi_password().map(Some)),
                        "Shows or hides the current Wi-Fi network's passphrase above (use the bar Wi-Fi menu for a scannable QR code)",
                        false,
                    ),
                    action(
                        "Copy Wi-Fi password",
                        get(move || pw_copy.copy_active_wifi_password().map(Some)),
                        "Copies the current Wi-Fi network's passphrase to the clipboard",
                        false,
                    ),
                    info("Internet speed", get(move || Ok(speed_info.speed_status.borrow().clone()))),
                    action(
                        "Run Internet speed test",
                        get(move || speed_run.run_speed_test().map(Some)),
                        "Measures download, upload, ping and jitter over your active connection",
                        false,
                    ),
                ],
            ),
            Section::new(
                "Wi-Fi",
                vec![
                    toggle(
                        "Wi-Fi",
                        get(move || Ok(on.service()?.wifi_enabled())),
                        set(move |enabled| switch.service()?.set_wifi_enabled(enabled)),
                        "",
                    ),
                    info("Wi-Fi Hotspot", get(move || hs_info.hotspot_status_text())),
                    action(
                        "Start or stop Wi-Fi Hotspot",
                        get(move || hs_toggle.toggle_hotspot().map(Some)),
                        "Shares this device's Internet connection with a WPA2 passphrase (view scannable QR code in the top-bar Wi-Fi menu)",
                        false,
                    ),
                    rows("Networks", get(move || networks.network_rows()), "No networks in range", ""),
                ],
            ),
            Section::new(
                "Wired",
                vec![rows("Wired connections", get(move || wired.wired_rows()), "No wired adapter", "")],
            ),
            Section::new("VPN", vec![rows("VPNs", get(move || vpns.vpn_rows()), "No VPN set up", "")]),
            Section::new(
                "Login pages",
                vec![action(
                    "Open the Wi-Fi login page",
                    get(move || portal.open_portal().map(Some)),
                    "For hotel, café and airport networks that ask you to sign in",
                    false,
                )],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    #[allow(clippy::too_many_lines)] // one control after another, as the Python page lists them
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let p = || Rc::clone(self);
        let (listed, chosen, choose) = (p(), p(), p());
        let (ip4, set_ip4, fixed4, set_fixed4) = (p(), p(), p(), p());
        let (ip6, set_ip6, fixed6, set_fixed6) = (p(), p(), p(), p());
        let (auto, set_auto, metered, set_metered, zone, set_zone, mac, set_mac, proxy, set_proxy) =
            (p(), p(), p(), p(), p(), p(), p(), p(), p(), p());
        let (copy_pw, iface_opts, iface_get, iface_set, monitor) = (p(), p(), p(), p(), p());
        let (hidden, set_hidden, join, import) = (p(), p(), p(), p());
        vec![
            Section::new(
                "Connection",
                vec![
                    choice(
                        "Connection to change",
                        get(move || listed.connections()),
                        get(move || Ok(chosen.selected.borrow().clone())),
                        set(move |uuid: String| {
                            choose.selected.replace(uuid);
                            Ok(())
                        }),
                        "",
                    ),
                    choice(
                        "IPv4",
                        get(|| Ok(options(&IP4_METHODS))),
                        get(move || Ok(ip4.ip(IPV4)?.method)),
                        set(move |v: String| set_ip4.set_ip_method(IPV4, &v)),
                        "",
                    ),
                    text(
                        "Fixed IPv4 address",
                        get(move || Ok(format_fixed(fixed4.ip(IPV4)?.manual.as_ref()))),
                        set(move |v: String| set_fixed4.set_fixed(IPV4, &v)),
                        "192.168.1.20/24, 192.168.1.1, 1.1.1.1",
                        "Address/prefix, then gateway and DNS servers; empty for automatic",
                    ),
                    choice(
                        "IPv6",
                        get(|| Ok(options(&IP6_METHODS))),
                        get(move || Ok(ip6.ip(IPV6)?.method)),
                        set(move |v: String| set_ip6.set_ip_method(IPV6, &v)),
                        "",
                    ),
                    text(
                        "Fixed IPv6 address",
                        get(move || Ok(format_fixed(fixed6.ip(IPV6)?.manual.as_ref()))),
                        set(move |v: String| set_fixed6.set_fixed(IPV6, &v)),
                        "2001:db8::20/64, 2001:db8::1",
                        "",
                    ),
                    toggle(
                        "Join automatically",
                        get(move || Ok(auto.details()?.autoconnect)),
                        set(move |v| set_auto.service()?.set_autoconnect(&set_auto.uuid()?, v)),
                        "",
                    ),
                    choice(
                        "Metered",
                        get(|| Ok(options(&METERED_LABELS))),
                        get(move || Ok(metered.details()?.metered)),
                        set(move |v: String| set_metered.service()?.set_metered(&set_metered.uuid()?, &v)),
                        "",
                    ),
                    choice(
                        "Network profile (firewall)",
                        get(|| Ok(options(&ZONE_LABELS))),
                        get(move || Ok(zone.details()?.zone)),
                        set(move |v: String| set_zone.service()?.set_zone(&set_zone.uuid()?, &v)),
                        "Assigns a firewalld zone whenever this network connects",
                    ),
                    choice(
                        "Wi-Fi hardware address",
                        get(|| Ok(options(&MAC_LABELS))),
                        get(move || Ok(mac.details()?.mac_policy)),
                        set(move |v: String| set_mac.service()?.set_mac_policy(&set_mac.uuid()?, &v)),
                        "A random address makes this computer harder to track between networks",
                    ),
                    text(
                        "Proxy configuration URL",
                        get(move || Ok(proxy.details()?.proxy)),
                        set(move |v: String| set_proxy.service()?.set_proxy(&set_proxy.uuid()?, &v)),
                        "http://proxy.example/proxy.pac",
                        "Empty for no proxy",
                    ),
                    action(
                        "Copy saved Wi-Fi password",
                        get(move || copy_pw.copy_saved_password().map(Some)),
                        "Copies the selected connection's Wi-Fi passphrase to the clipboard",
                        false,
                    ),
                ],
            ),
            Section::new(
                "Wi-Fi adapters",
                vec![
                    choice(
                        "Default Wi-Fi interface",
                        get(move || iface_opts.wifi_interface_options()),
                        get(move || iface_get.default_wifi_interface()),
                        set(move |v: String| iface_set.set_default_wifi_interface(&v)),
                        "Adapter used first when multiple Wi-Fi interfaces are present",
                    ),
                    rows(
                        "Monitor mode",
                        get(move || monitor.monitor_rows()),
                        "No adapter with monitor mode",
                        "Switch a capable Wi-Fi adapter between managed and monitor mode",
                    ),
                ],
            ),
            Section::new(
                "Hidden and imported networks",
                vec![
                    text(
                        "Hidden network name",
                        get(move || Ok(hidden.hidden_ssid.borrow().clone())),
                        set(move |ssid: String| {
                            set_hidden.hidden_ssid.replace(neodesk_core::pyrepr::strip(&ssid).to_owned());
                            Ok(())
                        }),
                        "",
                        "",
                    ),
                    rows("Join it", get(move || Ok(join.hidden_rows())), NOTHING_HERE, ""),
                    text(
                        "Import a VPN file",
                        get(|| Ok(String::new())),
                        set(move |path: String| import.import_vpn(&path)),
                        "~/Downloads/office.ovpn",
                        "OpenVPN .ovpn or WireGuard .conf",
                    ),
                ],
            ),
        ]
    }

    /// What the page shows when NetworkManager is not running.
    #[must_use]
    pub fn unavailable() -> Vec<Section> {
        vec![Section::new("Not available", vec![info("Status", get(|| Ok(SERVICE_MISSING.to_owned())))])]
    }

    /// The page (a notice when NetworkManager is not running).
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        if self.backend.is_none() {
            return PageSpec::basic_only("network", "Network", ICON, Self::unavailable);
        }
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new("network", "Network", ICON, move || basic.basic(), move || advanced.advanced())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::connected::fakes::{
        Call, FakeNetwork, HOME_UUID, VPN_UUID, action_of, change, control, options_of, press, read, rows_of, run,
    };
    use crate::settings::structure;

    fn recording() -> (Opener, Rc<RefCell<Vec<String>>>) {
        let opened = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&opened);
        (
            Rc::new(move |target: &str| {
                log.borrow_mut().push(target.to_owned());
                Ok(())
            }),
            opened,
        )
    }

    fn page() -> (Rc<NetworkPage>, Rc<FakeNetwork>, Rc<RefCell<Vec<String>>>) {
        let network = Rc::new(FakeNetwork::default());
        let (open, opened) = recording();
        (NetworkPage::new(Some(Rc::clone(&network) as Rc<dyn NetworkService>), open), network, opened)
    }

    fn row(spec: &PageSpec, list: &str, title: &str) -> Row {
        rows_of(&control(spec, list)).into_iter().find(|r| r.title == title).unwrap_or_else(|| panic!("no {title}"))
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (page, _, _) = page();
        assert_eq!(structure::render(&page.spec()), structure::golden("network"));
        let (open, _) = recording();
        assert_eq!(structure::render(&NetworkPage::new(None, open).spec()), structure::golden("network-missing"));
    }

    #[test]
    fn each_network_offers_what_fits_its_state() {
        let (page, network, _) = page();
        let spec = page.spec();
        let found: Vec<(String, String, Vec<String>)> = rows_of(&control(&spec, "Networks"))
            .into_iter()
            .map(|r| (r.title.clone(), r.detail.clone(), r.actions.iter().map(|a| a.label.clone()).collect()))
            .collect();
        let expected = [
            ("HomeNet", "Connected", vec!["Forget"]),
            ("Library", "Saved · 70%", vec!["Connect", "Forget"]),
            ("Cafe Secure", "Secured · 60%", vec!["Connect"]),
            ("Cafe Free", "Open · 50%", vec!["Connect"]),
        ];
        let expected: Vec<(String, String, Vec<String>)> = expected
            .iter()
            .map(|(t, d, a)| ((*t).to_owned(), (*d).to_owned(), a.iter().map(|s| (*s).to_owned()).collect()))
            .collect();
        assert_eq!(found, expected);
        assert!(action_of(&row(&spec, "Networks", "HomeNet"), "Forget").destructive);
        let secure = action_of(&row(&spec, "Networks", "Cafe Secure"), "Connect");
        assert_eq!((secure.text_hint.as_deref(), secure.secret), (Some("Password"), true));
        assert_eq!(action_of(&row(&spec, "Networks", "Cafe Free"), "Connect").text_hint, None);
        assert_eq!(run(&secure, "correct horse"), "Connecting to Cafe Secure…");
        assert_eq!(run(&action_of(&row(&spec, "Networks", "Library"), "Connect"), "ignored"), "Connecting to Library…");
        let _ = run(&action_of(&row(&spec, "Networks", "Library"), "Forget"), "");
        assert_eq!(
            *network.calls.borrow(),
            [
                Call::ConnectWifi("Cafe Secure".into(), "correct horse".into(), false),
                Call::ConnectWifi("Library".into(), String::new(), false),
                Call::Forget("Library".into()),
            ]
        );
    }

    #[test]
    fn wired_vpn_and_wifi_switch() {
        let (page, network, _) = page();
        let spec = page.spec();
        let wired: Vec<(String, String)> =
            rows_of(&control(&spec, "Wired connections")).into_iter().map(|r| (r.title, r.detail)).collect();
        assert_eq!(wired, [("eth0".to_owned(), "Cable unplugged".to_owned())]);
        let office = row(&spec, "VPNs", "Office");
        assert_eq!(office.detail, "Not connected");
        assert_eq!(run(&action_of(&office, "Connect"), ""), "Connecting Office…");
        assert_eq!(*network.calls.borrow(), [Call::Toggle(VPN_UUID.into())]);
        let _ = action_of(&row(&spec, "VPNs", "Office"), "Disconnect");
        change(&control(&spec, "Wi-Fi"), "false").unwrap();
        assert_eq!(read(&control(&spec, "Wi-Fi")), Ok("false".to_owned()));
    }

    #[test]
    fn the_login_page_button_opens_the_test_page() {
        let (page, network, opened) = page();
        let button = control(&page.spec(), "Open the Wi-Fi login page");
        assert!(press(&button).unwrap().contains("No login page detected"));
        network.login_page.set(true);
        assert_eq!(press(&button), Ok("Opened the login page".to_owned()));
        assert_eq!(*opened.borrow(), [PORTAL_PAGE, PORTAL_PAGE]);
    }

    #[test]
    fn a_browser_that_cannot_start_is_reported() {
        let network = Rc::new(FakeNetwork::default());
        let broken: Opener = Rc::new(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Failed to execute child process “systemd-run” (No such file or directory)",
            ))
        });
        let page = NetworkPage::new(Some(network as Rc<dyn NetworkService>), broken);
        let pressed = press(&control(&page.spec(), "Open the Wi-Fi login page"));
        assert_eq!(
            pressed,
            Err("the login page could not be opened: Failed to execute child process “systemd-run” (No such file or \
                 directory)"
                .to_owned())
        );
    }

    #[test]
    fn advanced_auto_selects_active_and_handles_cleared_selection() {
        let (page, _, _) = page();
        let spec = page.spec();
        assert_eq!(
            options_of(&control(&spec, "Connection to change"))[0],
            (String::new(), "Choose a connection".to_owned())
        );
        // Auto-selects active connection on open so details work immediately.
        assert_eq!(read(&control(&spec, "Connection to change")), Ok(HOME_UUID.to_owned()));
        assert_eq!(read(&control(&spec, "Join automatically")), Ok("true".to_owned()));
        // Clearing selection back to "" gracefully requires a selection before mutating.
        change(&control(&spec, "Connection to change"), "").unwrap();
        assert_eq!(read(&control(&spec, "IPv4")), Ok("auto".to_owned()));
        assert_eq!(read(&control(&spec, "Fixed IPv4 address")), Ok(String::new()));
        assert_eq!(
            change(&control(&spec, "Join automatically"), "false"),
            Err(SettingError::new("choose a connection first"))
        );
    }

    #[test]
    fn current_connection_profile_password_and_speed_test() {
        let (page, network, _) = page();
        *network.secret.borrow_mut() = Some("SuperSecret99!".to_owned());
        let spec = page.spec();
        assert!(read(&control(&spec, "Active network")).unwrap().contains("HomeNet"));
        assert!(read(&control(&spec, "IP & DNS")).unwrap().contains("192.168.1.42/24"));
        assert_eq!(read(&control(&spec, "Network profile")), Ok("public".to_owned()));
        change(&control(&spec, "Network profile"), "home").unwrap();
        assert_eq!(read(&control(&spec, "Network profile")), Ok("home".to_owned()));
        assert!(network.calls.borrow().contains(&Call::SetZone(HOME_UUID.into(), "home".into())));

        assert!(read(&control(&spec, "Wi-Fi password")).unwrap().contains("Hidden"));
        assert_eq!(press(&control(&spec, "Show Wi-Fi password")), Ok("Wi-Fi password shown above".to_owned()));
        assert_eq!(read(&control(&spec, "Wi-Fi password")), Ok("SuperSecret99!".to_owned()));
        assert_eq!(press(&control(&spec, "Show Wi-Fi password")), Ok("Wi-Fi password hidden".to_owned()));
        assert!(read(&control(&spec, "Wi-Fi password")).unwrap().contains("Hidden"));

        assert_eq!(read(&control(&spec, "Internet speed")), Ok("Not tested yet".to_owned()));
        assert_eq!(press(&control(&spec, "Run Internet speed test")), Ok("Running Internet speed test…".to_owned()));
        assert!(read(&control(&spec, "Internet speed")).unwrap().contains("450.0 Mbps"));
        assert!(network.calls.borrow().contains(&Call::SpeedTest));
    }

    #[test]
    fn editing_the_chosen_connection() {
        let (page, network, _) = page();
        let spec = page.spec();
        let last = || network.calls.borrow().last().cloned();
        assert!(options_of(&control(&spec, "Connection to change")).contains(&(HOME_UUID.into(), "HomeNet".into())));
        change(&control(&spec, "Connection to change"), HOME_UUID).unwrap();
        change(&control(&spec, "Fixed IPv4 address"), "192.168.1.20/24, 192.168.1.1, 1.1.1.1, 9.9.9.9").unwrap();
        let manual = ManualIp {
            address: "192.168.1.20/24".into(),
            gateway: "192.168.1.1".into(),
            dns: "1.1.1.1 9.9.9.9".into(),
        };
        assert_eq!(last(), Some(Call::SetIp(HOME_UUID.into(), 4, "manual".into(), Some(manual))));
        assert_eq!(read(&control(&spec, "IPv4")), Ok("manual".to_owned()));
        assert_eq!(
            read(&control(&spec, "Fixed IPv4 address")),
            Ok("192.168.1.20/24, 192.168.1.1, 1.1.1.1, 9.9.9.9".into())
        );
        change(&control(&spec, "Fixed IPv4 address"), "  ").unwrap();
        assert_eq!(last(), Some(Call::SetIp(HOME_UUID.into(), 4, "auto".into(), None)));
        assert_eq!(
            change(&control(&spec, "IPv6"), "manual"),
            Err(SettingError::new("type the fixed address below to switch to it"))
        );
        change(&control(&spec, "IPv6"), "disabled").unwrap();
        assert_eq!(read(&control(&spec, "IPv6")), Ok("disabled".to_owned()));
        change(&control(&spec, "Fixed IPv6 address"), "2001:db8::20/64").unwrap();
        let v6 = ManualIp { address: "2001:db8::20/64".into(), ..ManualIp::default() };
        assert_eq!(last(), Some(Call::SetIp(HOME_UUID.into(), 6, "manual".into(), Some(v6))));
        for (label, value) in [("Metered", "yes"), ("Wi-Fi hardware address", "random")] {
            assert!(options_of(&control(&spec, label)).iter().any(|(v, _)| v == value));
            change(&control(&spec, label), value).unwrap();
            assert_eq!(read(&control(&spec, label)), Ok(value.to_owned()));
        }
        change(&control(&spec, "Join automatically"), "false").unwrap();
        assert_eq!(read(&control(&spec, "Join automatically")), Ok("false".to_owned()));
        change(&control(&spec, "Proxy configuration URL"), "http://proxy.example/p.pac").unwrap();
        assert_eq!(read(&control(&spec, "Proxy configuration URL")), Ok("http://proxy.example/p.pac".to_owned()));
    }

    #[test]
    fn hidden_network_and_vpn_import() {
        let (page, network, _) = page();
        let spec = page.spec();
        let join = action_of(&rows_of(&control(&spec, "Join it"))[0], "Join");
        assert_eq!((join.run)("password1".into()), Err(SettingError::new("type the hidden network's name first")));
        change(&control(&spec, "Hidden network name"), "  Attic  ").unwrap();
        assert_eq!(rows_of(&control(&spec, "Join it"))[0].title, "Attic");
        assert_eq!(run(&join, "password1"), "Connecting to Attic…");
        assert_eq!(network.calls.borrow().last(), Some(&Call::ConnectWifi("Attic".into(), "password1".into(), true)));
        change(&control(&spec, "Import a VPN file"), "").unwrap();
        change(&control(&spec, "Import a VPN file"), "~/office.ovpn").unwrap();
        let imports: Vec<Call> =
            network.calls.borrow().iter().filter(|c| matches!(c, Call::ImportVpn(_))).cloned().collect();
        assert_eq!(imports, [Call::ImportVpn("~/office.ovpn".into())]);
    }

    #[test]
    fn fixed_address_text_round_trips() {
        let manual =
            ManualIp { address: "10.0.0.2/8".into(), gateway: "10.0.0.1".into(), dns: "1.1.1.1 8.8.8.8".into() };
        assert_eq!(parse_fixed(&format_fixed(Some(&manual))), manual);
        assert_eq!(parse_fixed("10.0.0.2/8"), ManualIp { address: "10.0.0.2/8".into(), ..ManualIp::default() });
        assert_eq!(format_fixed(None), "");
    }

    #[test]
    fn without_the_service_the_page_says_so() {
        let (open, _) = recording();
        let page = NetworkPage::new(None, open);
        let spec = page.spec();
        let basic = (spec.basic)();
        assert_eq!(basic.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Not available"]);
        assert_eq!(read(&basic[0].controls[0]), Ok(SERVICE_MISSING.to_owned()));
        assert!((spec.advanced)().is_empty());
        assert_eq!(page.service().err(), Some(SettingError::new(SERVICE_MISSING)));
    }

    #[test]
    fn wifi_adapters_default_interface_monitor_mode_and_password_copy() {
        use crate::settings::connected::backends::network::WifiAdapterInfo;
        let (desktop, _dir) = structure::desktop();
        let network = Rc::new(FakeNetwork::default());
        *network.adapters.borrow_mut() = vec![
            WifiAdapterInfo { interface: "wlan0".into(), supports_monitor: false, monitor_active: false },
            WifiAdapterInfo { interface: "wlan1".into(), supports_monitor: true, monitor_active: false },
        ];
        let (open, _) = recording();
        let page = NetworkPage::with_desktop(Some(Rc::clone(&network) as Rc<dyn NetworkService>), open, desktop);
        let spec = page.spec();

        assert_eq!(
            options_of(&control(&spec, "Default Wi-Fi interface")),
            [
                (String::new(), "Automatic".to_owned()),
                ("wlan0".to_owned(), "wlan0".to_owned()),
                ("wlan1".to_owned(), "wlan1".to_owned()),
            ]
        );
        change(&control(&spec, "Default Wi-Fi interface"), "wlan1").unwrap();
        assert_eq!(read(&control(&spec, "Default Wi-Fi interface")), Ok("wlan1".to_owned()));

        let monitor_list = rows_of(&control(&spec, "Monitor mode"));
        assert_eq!(monitor_list.len(), 1);
        assert_eq!(monitor_list[0].title, "wlan1");
        assert_eq!(monitor_list[0].detail, "Managed");
        assert_eq!(run(&action_of(&monitor_list[0], "Enable monitor mode"), ""), "Monitor mode enabled on wlan1");
        assert_eq!(network.calls.borrow().last(), Some(&Call::SetMonitorMode("wlan1".into(), true)));

        let monitor_list = rows_of(&control(&spec, "Monitor mode"));
        assert_eq!(monitor_list[0].detail, "Monitor mode");
        assert_eq!(run(&action_of(&monitor_list[0], "Disable monitor mode"), ""), "Monitor mode disabled on wlan1");

        // Clearing the selection requires choosing one first; active/open connections report no password.
        change(&control(&spec, "Connection to change"), "").unwrap();
        assert_eq!(press(&control(&spec, "Copy saved Wi-Fi password")), Err("choose a connection first".to_owned()));
        change(&control(&spec, "Connection to change"), HOME_UUID).unwrap();
        assert_eq!(
            press(&control(&spec, "Copy saved Wi-Fi password")),
            Ok("No saved Wi-Fi password for this connection".to_owned())
        );
    }
}
