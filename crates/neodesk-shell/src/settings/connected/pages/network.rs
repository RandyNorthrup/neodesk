// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Network page: Wi-Fi, wired, VPN and login pages; per-connection addressing, privacy and proxy
//! (`neodesk.settings.pages.network`).

use std::cell::RefCell;
use std::rc::Rc;

use neodesk_core::adblock;
use neodesk_core::config::Value as ConfigValue;
use neodesk_core::hotspot::HotspotProfile;

use crate::settings::connected::backends::ipaddr::{IPV4, IPV6};
use crate::settings::connected::backends::network::{
    Details, IpConfig, ManualIp, NetworkService, OPENVPN_PROTO_PORTS, PORTAL_PAGE, SHARE_ACCESS_LEVELS,
    SHARE_WIFI_BANDS, SHARE_WIFI_SECURITY, ShareSpec, VPN_SETUP_KINDS, VpnSetupSpec,
};
use crate::settings::context::Desktop;
use crate::settings::controls::build::{
    NOTHING_HERE, action, choice, draft_file_text, draft_secret_text, draft_text, file_text, group, info, rows, text,
    toggle,
};
use crate::settings::controls::{
    Control, Options, PageSpec, Res, Row, RowAction, Section, SettingError, get, options, set,
};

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
    [("public", "Public (Untrusted — hides shared files)"), ("home", "Private (Home / Work — trusted LAN)")];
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

/// Runs `neodesk-helper` for the built-in ad blocker (`helper::run_status`; tests record).
pub type AdblockRunner = Rc<dyn Fn(&[String]) -> Result<(i32, String), String>>;

fn default_adblock_runner() -> AdblockRunner {
    Rc::new(neodesk_core::helper::run_status)
}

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
    vpn_draft: RefCell<VpnSetupSpec>,
    wg_public_key: RefCell<String>,
    share_draft: RefCell<ShareSpec>,
    hotspot_profile_sel: RefCell<String>,
    hotspot_draft: RefCell<HotspotProfile>,
    adblock_files: adblock::Files,
    adblock_run: AdblockRunner,
}

impl NetworkPage {
    /// Bind the page; `open` opens the login page.
    #[must_use]
    pub fn new(backend: Option<Rc<dyn NetworkService>>, open: Opener) -> Rc<Self> {
        Self::build(backend, open, None, adblock::Files::default(), default_adblock_runner())
    }

    /// Bind the page with `desktop` so `[network] default_wifi_interface` can be read and saved.
    #[must_use]
    pub fn with_desktop(backend: Option<Rc<dyn NetworkService>>, open: Opener, desktop: Rc<Desktop>) -> Rc<Self> {
        Self::build(backend, open, Some(desktop), adblock::Files::default(), default_adblock_runner())
    }

    /// Bind the page with custom ad-blocker storage and helper runner (for hermetic tests).
    #[must_use]
    pub fn with_adblock(
        backend: Option<Rc<dyn NetworkService>>,
        open: Opener,
        desktop: Option<Rc<Desktop>>,
        adblock_files: adblock::Files,
        adblock_run: AdblockRunner,
    ) -> Rc<Self> {
        Self::build(backend, open, desktop, adblock_files, adblock_run)
    }

    fn build(
        backend: Option<Rc<dyn NetworkService>>,
        open: Opener,
        desktop: Option<Rc<Desktop>>,
        adblock_files: adblock::Files,
        adblock_run: AdblockRunner,
    ) -> Rc<Self> {
        let initial_selected = backend.as_ref().and_then(|b| b.active_summary().map(|s| s.uuid)).unwrap_or_default();
        Rc::new(Self {
            backend,
            open,
            desktop,
            selected: RefCell::new(initial_selected),
            hidden_ssid: RefCell::new(String::new()),
            revealed_password: RefCell::new(None),
            speed_status: Rc::new(RefCell::new("Not tested yet".to_owned())),
            vpn_draft: RefCell::new(VpnSetupSpec::default()),
            wg_public_key: RefCell::new(String::new()),
            share_draft: RefCell::new(ShareSpec::default()),
            hotspot_profile_sel: RefCell::new(String::new()),
            hotspot_draft: RefCell::new(HotspotProfile::default()),
            adblock_files,
            adblock_run,
        })
    }

    fn adblock_enabled(&self) -> bool {
        self.adblock_files.status().on
    }

    fn set_adblock_enabled(&self, on: bool) -> Res<()> {
        adblock::switch(on, self.adblock_run.as_ref()).map_err(|err| SettingError::new(err.0))
    }

    fn adblock_updated_text(&self) -> String {
        self.adblock_files.status().list_date.unwrap_or_else(|| "Not available".to_owned())
    }

    fn allow_adblock_site(&self, typed: &str) -> Res<()> {
        if typed.trim().is_empty() {
            return Ok(());
        }
        adblock::allow(typed, self.adblock_run.as_ref()).map_err(|err| SettingError::new(err.0))?;
        Ok(())
    }

    fn adblock_allowed_rows(self: &Rc<Self>) -> Vec<Row> {
        let sites = self.adblock_files.status().allowed;
        sites
            .into_iter()
            .map(|site| {
                let p = Rc::clone(self);
                let name = site.clone();
                Row::new(
                    &site,
                    "Never blocked (including subdomains)",
                    vec![
                        RowAction::new("Remove", move || {
                            adblock::disallow(&name, p.adblock_run.as_ref()).map_err(|err| SettingError::new(err.0))?;
                            Ok(format!("Removed {name} from allowed sites"))
                        })
                        .destructive(),
                    ],
                    "web-browser-symbolic",
                )
            })
            .collect()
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

    /// VPN connections with Connect/Disconnect and Remove.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn vpn_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        Ok(service
            .vpns()
            .into_iter()
            .map(|vpn| {
                let (svc_toggle, uuid_toggle) = (Rc::clone(&service), vpn.uuid.clone());
                let toggle = RowAction::new(if vpn.active { "Disconnect" } else { "Connect" }, move || {
                    svc_toggle.toggle(&uuid_toggle)
                });
                let (svc_del, uuid_del) = (Rc::clone(&service), vpn.uuid.clone());
                let remove = RowAction::new("Remove", move || svc_del.delete_connection(&uuid_del)).destructive();
                let status = if vpn.active { "Connected" } else { "Not connected" };
                let detail =
                    if vpn.vpn_kind.is_empty() { status.to_owned() } else { format!("{status} · {}", vpn.vpn_kind) };
                Row::new(&vpn.name, &detail, vec![toggle, remove], "network-vpn-symbolic")
            })
            .collect())
    }

    fn set_vpn_kind(&self, kind: &str) {
        let mut draft = self.vpn_draft.borrow_mut();
        if draft.kind != kind {
            *draft = VpnSetupSpec {
                kind: kind.to_owned(),
                group: if kind == "openvpn" { "udp-1194".to_owned() } else { String::new() },
                wg_allowed_ips: if kind == "wireguard" { "0.0.0.0/0, ::/0".to_owned() } else { String::new() },
                ..VpnSetupSpec::default()
            };
            self.wg_public_key.borrow_mut().clear();
        }
    }

    fn generate_wg_keys(&self) -> Res<String> {
        let (priv_key, pub_key) = self.service()?.generate_wireguard_keypair()?;
        self.vpn_draft.borrow_mut().wg_private_key = priv_key;
        self.wg_public_key.replace(pub_key.clone());
        Ok(match neodesk_core::launching::copy_text(&pub_key) {
            Ok(()) => format!("Generated WireGuard keypair — public key copied: {pub_key}"),
            Err(_) => format!("Generated WireGuard keypair — public key: {pub_key}"),
        })
    }

    fn save_vpn_draft(&self) -> Res<String> {
        let spec = self.vpn_draft.borrow().clone();
        let msg = self.service()?.create_vpn(&spec)?;
        *self.vpn_draft.borrow_mut() = VpnSetupSpec::default();
        self.wg_public_key.borrow_mut().clear();
        Ok(msg)
    }

    fn cancel_vpn_draft(&self) -> String {
        *self.vpn_draft.borrow_mut() = VpnSetupSpec::default();
        self.wg_public_key.borrow_mut().clear();
        "VPN setup canceled".to_owned()
    }

    /// Dynamic controls tailored to the selected VPN protocol in `Add a VPN connection`.
    #[allow(clippy::too_many_lines)] // clear per-protocol form layout
    pub fn vpn_setup_controls(self: &Rc<Self>) -> Vec<Control> {
        let kind = self.vpn_draft.borrow().kind.clone();
        if kind.is_empty() {
            return Vec::new();
        }
        let p = || Rc::clone(self);
        let cert_pats: &[&str] = &["*.crt", "*.pem", "*.cer", "*.der", "*.p12", "*.pfx", "*.key"];
        let mut out: Vec<Control> = Vec::new();

        let (g_name, s_name) = (p(), p());
        out.push(draft_text(
            "Connection name",
            get(move || Ok(g_name.vpn_draft.borrow().name.clone())),
            set(move |v: String| {
                s_name.vpn_draft.borrow_mut().name = v;
                Ok(())
            }),
            "Home VPN or Work VPN",
            "",
        ));

        let gw_placeholder = match kind.as_str() {
            "wireguard" => "vpn.example.com:51820",
            "openconnect-anyconnect" | "openconnect-gp" | "openconnect-pulse" | "openconnect-fortinet" => {
                "vpn.company.com"
            }
            _ => "vpn.example.com",
        };
        let (read_gw, write_gw) = (p(), p());
        out.push(draft_text(
            "Server / Gateway",
            get(move || Ok(read_gw.vpn_draft.borrow().gateway.clone())),
            set(move |v: String| {
                write_gw.vpn_draft.borrow_mut().gateway = v;
                Ok(())
            }),
            gw_placeholder,
            "",
        ));

        match kind.as_str() {
            "wireguard" => {
                let (g_addr, s_addr) = (p(), p());
                out.push(draft_text(
                    "Local IP address",
                    get(move || Ok(g_addr.vpn_draft.borrow().wg_address.clone())),
                    set(move |v: String| {
                        s_addr.vpn_draft.borrow_mut().wg_address = v;
                        Ok(())
                    }),
                    "10.0.0.2/24, 1.1.1.1",
                    "Interface IP/prefix (add comma + DNS server if needed)",
                ));
                let (g_priv, s_priv) = (p(), p());
                out.push(draft_secret_text(
                    "Private key",
                    get(move || Ok(g_priv.vpn_draft.borrow().wg_private_key.clone())),
                    set(move |v: String| {
                        s_priv.vpn_draft.borrow_mut().wg_private_key = v;
                        Ok(())
                    }),
                    "Base64 private key (or click Generate keypair)",
                    "",
                ));
                let wg_gen = p();
                out.push(rows(
                    "WireGuard keypair",
                    get(move || {
                        let wg_page = Rc::clone(&wg_gen);
                        let pub_k = wg_gen.wg_public_key.borrow().clone();
                        let detail = if pub_k.is_empty() {
                            "Creates a new private key here and copies your public key for your server".to_owned()
                        } else {
                            format!("Public key (copied): {pub_k}")
                        };
                        Ok(vec![Row::new(
                            "Generate client keys",
                            &detail,
                            vec![RowAction::new("Generate keypair", move || wg_page.generate_wg_keys())],
                            "dialog-password-symbolic",
                        )])
                    }),
                    NOTHING_HERE,
                    "",
                ));
                let (g_spub, s_spub) = (p(), p());
                out.push(draft_text(
                    "Server public key",
                    get(move || Ok(g_spub.vpn_draft.borrow().wg_server_pubkey.clone())),
                    set(move |v: String| {
                        s_spub.vpn_draft.borrow_mut().wg_server_pubkey = v;
                        Ok(())
                    }),
                    "Base64 peer public key from your VPN server",
                    "",
                ));
                let (g_psk, s_psk) = (p(), p());
                out.push(draft_secret_text(
                    "Preshared key (optional)",
                    get(move || Ok(g_psk.vpn_draft.borrow().psk.clone())),
                    set(move |v: String| {
                        s_psk.vpn_draft.borrow_mut().psk = v;
                        Ok(())
                    }),
                    "Optional extra post-quantum symmetric key",
                    "",
                ));
                let (g_allow, s_allow) = (p(), p());
                out.push(draft_text(
                    "Allowed IPs",
                    get(move || Ok(g_allow.vpn_draft.borrow().wg_allowed_ips.clone())),
                    set(move |v: String| {
                        s_allow.vpn_draft.borrow_mut().wg_allowed_ips = v;
                        Ok(())
                    }),
                    "0.0.0.0/0, ::/0",
                    "Subnets routed through the tunnel (e.g. 192.0.2.0/24 for home LAN only)",
                ));
            }
            "openvpn" => {
                let (g_proto, s_proto) = (p(), p());
                out.push(choice(
                    "Protocol & port",
                    get(|| Ok(options(&OPENVPN_PROTO_PORTS))),
                    get(move || Ok(g_proto.vpn_draft.borrow().group.clone())),
                    set(move |v: String| {
                        s_proto.vpn_draft.borrow_mut().group = v;
                        Ok(())
                    }),
                    "",
                ));
                let (g_u, s_u) = (p(), p());
                out.push(draft_text(
                    "Username",
                    get(move || Ok(g_u.vpn_draft.borrow().username.clone())),
                    set(move |v: String| {
                        s_u.vpn_draft.borrow_mut().username = v;
                        Ok(())
                    }),
                    "VPN account username",
                    "",
                ));
                let (g_pw, s_pw) = (p(), p());
                out.push(draft_secret_text(
                    "Password (optional)",
                    get(move || Ok(g_pw.vpn_draft.borrow().password.clone())),
                    set(move |v: String| {
                        s_pw.vpn_draft.borrow_mut().password = v;
                        Ok(())
                    }),
                    "Leave blank to be asked each time you connect",
                    "",
                ));
                let (g_ca, s_ca) = (p(), p());
                out.push(draft_file_text(
                    "CA certificate (optional)",
                    get(move || Ok(g_ca.vpn_draft.borrow().ca_cert.clone())),
                    set(move |v: String| {
                        s_ca.vpn_draft.borrow_mut().ca_cert = v;
                        Ok(())
                    }),
                    "~/Downloads/ca.crt",
                    "",
                    "Choose CA Certificate",
                    cert_pats,
                ));
                let (read_cert, write_cert) = (p(), p());
                out.push(draft_file_text(
                    "Client certificate (optional)",
                    get(move || Ok(read_cert.vpn_draft.borrow().client_cert.clone())),
                    set(move |v: String| {
                        write_cert.vpn_draft.borrow_mut().client_cert = v;
                        Ok(())
                    }),
                    "~/Downloads/client.crt",
                    "",
                    "Choose Client Certificate",
                    cert_pats,
                ));
                let (read_key, write_key) = (p(), p());
                out.push(draft_file_text(
                    "Client private key (optional)",
                    get(move || Ok(read_key.vpn_draft.borrow().client_key.clone())),
                    set(move |v: String| {
                        write_key.vpn_draft.borrow_mut().client_key = v;
                        Ok(())
                    }),
                    "~/Downloads/client.key",
                    "",
                    "Choose Client Private Key",
                    cert_pats,
                ));
            }
            "ikev2" => {
                let (g_u, s_u) = (p(), p());
                out.push(draft_text(
                    "Username",
                    get(move || Ok(g_u.vpn_draft.borrow().username.clone())),
                    set(move |v: String| {
                        s_u.vpn_draft.borrow_mut().username = v;
                        Ok(())
                    }),
                    "EAP username (leave blank if using a pre-shared key)",
                    "",
                ));
                let (g_pw, s_pw) = (p(), p());
                out.push(draft_secret_text(
                    "Password (optional)",
                    get(move || Ok(g_pw.vpn_draft.borrow().password.clone())),
                    set(move |v: String| {
                        s_pw.vpn_draft.borrow_mut().password = v;
                        Ok(())
                    }),
                    "EAP password (leave blank to prompt on connect)",
                    "",
                ));
                let (g_psk, s_psk) = (p(), p());
                out.push(draft_secret_text(
                    "Pre-shared key (optional)",
                    get(move || Ok(g_psk.vpn_draft.borrow().psk.clone())),
                    set(move |v: String| {
                        s_psk.vpn_draft.borrow_mut().psk = v;
                        Ok(())
                    }),
                    "Only needed for PSK authentication without a username",
                    "",
                ));
                let (g_ca, s_ca) = (p(), p());
                out.push(draft_file_text(
                    "CA certificate (optional)",
                    get(move || Ok(g_ca.vpn_draft.borrow().ca_cert.clone())),
                    set(move |v: String| {
                        s_ca.vpn_draft.borrow_mut().ca_cert = v;
                        Ok(())
                    }),
                    "~/Downloads/ca.pem",
                    "Empty uses system trusted root certificates",
                    "Choose CA Certificate",
                    cert_pats,
                ));
            }
            "l2tp" => {
                let (g_u, s_u) = (p(), p());
                out.push(draft_text(
                    "Username",
                    get(move || Ok(g_u.vpn_draft.borrow().username.clone())),
                    set(move |v: String| {
                        s_u.vpn_draft.borrow_mut().username = v;
                        Ok(())
                    }),
                    "VPN account username",
                    "",
                ));
                let (g_pw, s_pw) = (p(), p());
                out.push(draft_secret_text(
                    "Password (optional)",
                    get(move || Ok(g_pw.vpn_draft.borrow().password.clone())),
                    set(move |v: String| {
                        s_pw.vpn_draft.borrow_mut().password = v;
                        Ok(())
                    }),
                    "Leave blank to prompt on connect",
                    "",
                ));
                let (g_psk, s_psk) = (p(), p());
                out.push(draft_secret_text(
                    "IPsec pre-shared key (PSK)",
                    get(move || Ok(g_psk.vpn_draft.borrow().psk.clone())),
                    set(move |v: String| {
                        s_psk.vpn_draft.borrow_mut().psk = v;
                        Ok(())
                    }),
                    "Shared IPsec secret from your router or IT admin",
                    "",
                ));
            }
            "openconnect-anyconnect" | "openconnect-gp" | "openconnect-pulse" | "openconnect-fortinet" => {
                let (g_u, s_u) = (p(), p());
                out.push(draft_text(
                    "Username (optional)",
                    get(move || Ok(g_u.vpn_draft.borrow().username.clone())),
                    set(move |v: String| {
                        s_u.vpn_draft.borrow_mut().username = v;
                        Ok(())
                    }),
                    "Corporate username (SSO / MFA prompts automatically on connect)",
                    "",
                ));
                let (g_ca, s_ca) = (p(), p());
                out.push(draft_file_text(
                    "CA certificate (optional)",
                    get(move || Ok(g_ca.vpn_draft.borrow().ca_cert.clone())),
                    set(move |v: String| {
                        s_ca.vpn_draft.borrow_mut().ca_cert = v;
                        Ok(())
                    }),
                    "~/Downloads/company-ca.pem",
                    "Empty uses system trusted root certificates",
                    "Choose CA Certificate",
                    cert_pats,
                ));
            }
            "vpnc" => {
                let (g_grp, s_grp) = (p(), p());
                out.push(draft_text(
                    "Group name",
                    get(move || Ok(g_grp.vpn_draft.borrow().group.clone())),
                    set(move |v: String| {
                        s_grp.vpn_draft.borrow_mut().group = v;
                        Ok(())
                    }),
                    "Cisco IPsec Group ID",
                    "",
                ));
                let (g_psk, s_psk) = (p(), p());
                out.push(draft_secret_text(
                    "Group secret",
                    get(move || Ok(g_psk.vpn_draft.borrow().psk.clone())),
                    set(move |v: String| {
                        s_psk.vpn_draft.borrow_mut().psk = v;
                        Ok(())
                    }),
                    "IPsec group password / shared secret",
                    "",
                ));
                let (g_u, s_u) = (p(), p());
                out.push(draft_text(
                    "Username",
                    get(move || Ok(g_u.vpn_draft.borrow().username.clone())),
                    set(move |v: String| {
                        s_u.vpn_draft.borrow_mut().username = v;
                        Ok(())
                    }),
                    "Xauth username",
                    "",
                ));
                let (g_pw, s_pw) = (p(), p());
                out.push(draft_secret_text(
                    "Password (optional)",
                    get(move || Ok(g_pw.vpn_draft.borrow().password.clone())),
                    set(move |v: String| {
                        s_pw.vpn_draft.borrow_mut().password = v;
                        Ok(())
                    }),
                    "Leave blank to prompt on connect",
                    "",
                ));
            }
            "pptp" => {
                let (g_u, s_u) = (p(), p());
                out.push(draft_text(
                    "Username",
                    get(move || Ok(g_u.vpn_draft.borrow().username.clone())),
                    set(move |v: String| {
                        s_u.vpn_draft.borrow_mut().username = v;
                        Ok(())
                    }),
                    "PPTP username",
                    "",
                ));
                let (g_pw, s_pw) = (p(), p());
                out.push(draft_secret_text(
                    "Password (optional)",
                    get(move || Ok(g_pw.vpn_draft.borrow().password.clone())),
                    set(move |v: String| {
                        s_pw.vpn_draft.borrow_mut().password = v;
                        Ok(())
                    }),
                    "Leave blank to prompt on connect",
                    "",
                ));
                let (g_dom, s_dom) = (p(), p());
                out.push(draft_text(
                    "NT Domain (optional)",
                    get(move || Ok(g_dom.vpn_draft.borrow().group.clone())),
                    set(move |v: String| {
                        s_dom.vpn_draft.borrow_mut().group = v;
                        Ok(())
                    }),
                    "WORKGROUP or CORP",
                    "",
                ));
            }
            _ => {}
        }

        let (g_split, s_split) = (p(), p());
        out.push(toggle(
            "Split tunnel (VPN resources only)",
            get(move || Ok(g_split.vpn_draft.borrow().split_tunnel)),
            set(move |v| {
                s_split.vpn_draft.borrow_mut().split_tunnel = v;
                Ok(())
            }),
            "Keep normal Internet traffic direct while routing private home or office subnets over the VPN",
        ));
        let (g_auto, s_auto) = (p(), p());
        out.push(toggle(
            "Connect automatically",
            get(move || Ok(g_auto.vpn_draft.borrow().autoconnect)),
            set(move |v| {
                s_auto.vpn_draft.borrow_mut().autoconnect = v;
                Ok(())
            }),
            "Automatically reconnect this VPN whenever networking comes online",
        ));
        let (save_p, cancel_p) = (p(), p());
        out.push(rows(
            "Finish setup",
            get(move || {
                let (s, c) = (Rc::clone(&save_p), Rc::clone(&cancel_p));
                Ok(vec![Row::new(
                    "Save new VPN profile",
                    "Saves directly into NetworkManager and appears in your VPNs list above",
                    vec![
                        RowAction::new("Create VPN connection", move || s.save_vpn_draft()),
                        RowAction::new("Cancel", move || Ok(c.cancel_vpn_draft())),
                    ],
                    "network-vpn-symbolic",
                )])
            }),
            NOTHING_HERE,
            "",
        ));
        out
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
                neodesk_core::launching::copy_secret(&password)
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
                neodesk_core::launching::copy_secret(&password)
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

    /// All local adapters available for Internet Connection Sharing (`Choice` options).
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn share_adapter_options(&self) -> Res<Options> {
        let mut found = options(&[("", "Choose an adapter to share Internet")]);
        for adapter in self.service()?.share_adapters() {
            found.push((adapter.key, adapter.label));
        }
        Ok(found)
    }

    /// Active Internet Connection Sharing sessions with 1-click `Stop sharing`.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn active_share_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        Ok(service
            .active_shares()
            .into_iter()
            .map(|share| {
                let svc = Rc::clone(&service);
                let stop_share = share.clone();
                let stop = RowAction::new("Stop sharing", move || svc.stop_sharing(&stop_share)).destructive();
                let icon = if share.bluetooth_adapter.is_some() {
                    "bluetooth-active-symbolic"
                } else if share.summary.starts_with("Wi-Fi") {
                    "network-wireless-hotspot-symbolic"
                } else {
                    "network-wired-symbolic"
                };
                Row::new(&share.name, &share.summary, vec![stop], icon)
            })
            .collect())
    }

    fn set_share_target(&self, target: &str) {
        let mut draft = self.share_draft.borrow_mut();
        if draft.target != target {
            *draft = ShareSpec {
                target: target.to_owned(),
                security: if target.starts_with("wifi:") { "wpa2".to_owned() } else { String::new() },
                band: if target.starts_with("wifi:") { "auto".to_owned() } else { String::new() },
                access_level: "isolated".to_owned(),
                ..ShareSpec::default()
            };
        }
    }

    fn start_share_draft(&self) -> Res<String> {
        let spec = self.share_draft.borrow().clone();
        let msg = self.service()?.start_sharing(&spec)?;
        *self.share_draft.borrow_mut() = ShareSpec::default();
        Ok(msg)
    }

    fn cancel_share_draft(&self) -> String {
        *self.share_draft.borrow_mut() = ShareSpec::default();
        "Internet sharing setup canceled".to_owned()
    }

    /// Saved Hotspot profiles (`Guest`, `Private`, custom) plus `+ Create new profile…`.
    ///
    /// # Errors
    /// NetworkManager is not running.
    pub fn hotspot_profile_options(&self) -> Res<Options> {
        let store = self.service()?.hotspot_profiles();
        let mut out = options(&[("", "Choose a hotspot profile to edit or start")]);
        for p in &store.profiles {
            out.push((p.id.clone(), format!("{} — {}", p.name, p.summary())));
        }
        out.push(("__new__".to_owned(), "+ Create new hotspot profile…".to_owned()));
        Ok(out)
    }

    fn select_hotspot_profile(&self, selected: &str) -> Res<()> {
        if self.hotspot_profile_sel.borrow().as_str() == selected {
            return Ok(());
        }
        self.hotspot_profile_sel.replace(selected.to_owned());
        if selected.is_empty() {
            return Ok(());
        }
        if selected == "__new__" {
            self.hotspot_draft.replace(HotspotProfile {
                id: String::new(),
                name: String::new(),
                builtin: false,
                ssid: String::new(),
                passphrase: String::new(),
                security: "wpa2".to_owned(),
                band: "auto".to_owned(),
                hidden_ssid: false,
                ap_isolation: true,
                access_level: "isolated".to_owned(),
                download_mbps: 0,
                upload_mbps: 0,
                max_clients: 0,
                auto_stop_minutes: 0,
            });
            return Ok(());
        }
        let store = self.service()?.hotspot_profiles();
        if let Some(found) = store.get(selected) {
            self.hotspot_draft.replace(found.clone());
        }
        Ok(())
    }

    fn save_hotspot_profile_draft(&self) -> Res<String> {
        let draft = self.hotspot_draft.borrow().clone();
        let msg = self.service()?.save_hotspot_profile(draft)?;
        self.hotspot_profile_sel.borrow_mut().clear();
        Ok(msg)
    }

    fn start_hotspot_profile_draft(&self) -> Res<String> {
        let draft = self.hotspot_draft.borrow().clone();
        self.service()?.start_hotspot_profile(&draft)
    }

    fn delete_hotspot_profile_draft(&self) -> Res<String> {
        let id = self.hotspot_draft.borrow().id.clone();
        let msg = self.service()?.delete_hotspot_profile(&id)?;
        self.hotspot_profile_sel.borrow_mut().clear();
        Ok(msg)
    }

    fn cancel_hotspot_profile_draft(&self) -> String {
        self.hotspot_profile_sel.borrow_mut().clear();
        "Hotspot profile editor closed".to_owned()
    }

    /// Dynamic Hotspot Profile editor controls (name, SSID, security, band, privacy/access, custom Mbps/device/time limits).
    #[allow(clippy::too_many_lines)] // clear full profile & limits editor
    pub fn hotspot_profile_controls(self: &Rc<Self>) -> Vec<Control> {
        let sel = self.hotspot_profile_sel.borrow().clone();
        if sel.is_empty() {
            return Vec::new();
        }
        let p = || Rc::clone(self);
        let parse_u32 = |raw: &str, label: &str| -> Res<u32> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(0);
            }
            trimmed
                .parse::<u32>()
                .map_err(|_| SettingError(format!("{label} must be a whole number (0 for unlimited)")))
        };
        let is_builtin = self.hotspot_draft.borrow().builtin;
        let is_new = sel == "__new__";
        let mut out: Vec<Control> = Vec::new();

        let (r_pname, w_pname) = (p(), p());
        out.push(draft_text(
            "Profile name",
            get(move || Ok(r_pname.hotspot_draft.borrow().name.clone())),
            set(move |v: String| {
                w_pname.hotspot_draft.borrow_mut().name = v;
                Ok(())
            }),
            "Guest, Private, Gaming LAN, Work Demo…",
            "",
        ));
        let (r_ssid, w_ssid) = (p(), p());
        out.push(draft_text(
            "Hotspot network name (SSID)",
            get(move || Ok(r_ssid.hotspot_draft.borrow().ssid.clone())),
            set(move |v: String| {
                w_ssid.hotspot_draft.borrow_mut().ssid = v;
                Ok(())
            }),
            "NeoDesk-Guest",
            "",
        ));
        let (r_sec, w_sec) = (p(), p());
        out.push(choice(
            "Hotspot security",
            get(|| Ok(options(&SHARE_WIFI_SECURITY))),
            get(move || Ok(r_sec.hotspot_draft.borrow().security.clone())),
            set(move |v: String| {
                w_sec.hotspot_draft.borrow_mut().security = v;
                Ok(())
            }),
            "",
        ));
        let (r_pw, w_pw) = (p(), p());
        out.push(draft_secret_text(
            "Hotspot passphrase",
            get(move || Ok(r_pw.hotspot_draft.borrow().passphrase.clone())),
            set(move |v: String| {
                w_pw.hotspot_draft.borrow_mut().passphrase = v;
                Ok(())
            }),
            "8–63 characters (blank auto-generates)",
            "",
        ));
        let (r_band, w_band) = (p(), p());
        out.push(choice(
            "Hotspot radio band",
            get(|| Ok(options(&SHARE_WIFI_BANDS))),
            get(move || Ok(r_band.hotspot_draft.borrow().band.clone())),
            set(move |v: String| {
                w_band.hotspot_draft.borrow_mut().band = v;
                Ok(())
            }),
            "5 GHz gives highest throughput; 2.4 GHz maximizes range",
        ));
        let (r_acc, w_acc) = (p(), p());
        out.push(choice(
            "Hotspot access level & privacy",
            get(|| Ok(options(&SHARE_ACCESS_LEVELS))),
            get(move || Ok(r_acc.hotspot_draft.borrow().access_level.clone())),
            set(move |v: String| {
                w_acc.hotspot_draft.borrow_mut().access_level = v;
                Ok(())
            }),
            "Guest defaults to Isolated (Internet only); Private defaults to Full Access",
        ));
        let (r_hide, w_hide) = (p(), p());
        out.push(toggle(
            "Hide hotspot SSID",
            get(move || Ok(r_hide.hotspot_draft.borrow().hidden_ssid)),
            set(move |v| {
                w_hide.hotspot_draft.borrow_mut().hidden_ssid = v;
                Ok(())
            }),
            "",
        ));
        let (r_iso, w_iso) = (p(), p());
        out.push(toggle(
            "Client-to-client AP isolation",
            get(move || Ok(r_iso.hotspot_draft.borrow().ap_isolation)),
            set(move |v| {
                w_iso.hotspot_draft.borrow_mut().ap_isolation = v;
                Ok(())
            }),
            "Block guest devices from seeing each other on the hotspot",
        ));
        let (r_down, w_down) = (p(), p());
        out.push(draft_text(
            "Download speed limit (Mbps)",
            get(move || Ok(r_down.hotspot_draft.borrow().download_mbps.to_string())),
            set(move |v: String| {
                w_down.hotspot_draft.borrow_mut().download_mbps = parse_u32(&v, "Download speed limit")?;
                Ok(())
            }),
            "0 = unlimited (e.g. 25 for Guest)",
            "Enforced in the Linux kernel via tc traffic shaping",
        ));
        let (r_up, w_up) = (p(), p());
        out.push(draft_text(
            "Upload speed limit (Mbps)",
            get(move || Ok(r_up.hotspot_draft.borrow().upload_mbps.to_string())),
            set(move |v: String| {
                w_up.hotspot_draft.borrow_mut().upload_mbps = parse_u32(&v, "Upload speed limit")?;
                Ok(())
            }),
            "0 = unlimited (e.g. 10 for Guest)",
            "",
        ));
        let (r_max, w_max) = (p(), p());
        out.push(draft_text(
            "Max connected devices",
            get(move || Ok(r_max.hotspot_draft.borrow().max_clients.to_string())),
            set(move |v: String| {
                w_max.hotspot_draft.borrow_mut().max_clients = parse_u32(&v, "Max connected devices")?;
                Ok(())
            }),
            "0 = unlimited (e.g. 5 for Guest)",
            "",
        ));
        let (r_time, w_time) = (p(), p());
        out.push(draft_text(
            "Auto-stop after (minutes)",
            get(move || Ok(r_time.hotspot_draft.borrow().auto_stop_minutes.to_string())),
            set(move |v: String| {
                w_time.hotspot_draft.borrow_mut().auto_stop_minutes = parse_u32(&v, "Auto-stop minutes")?;
                Ok(())
            }),
            "0 = stay on until stopped (e.g. 120 for Guest)",
            "",
        ));

        let (sv, st, dl, cn) = (p(), p(), p(), p());
        out.push(rows(
            "Profile actions",
            get(move || {
                let mut actions = vec![
                    RowAction::new("Save profile", {
                        let sv = Rc::clone(&sv);
                        move || sv.save_hotspot_profile_draft()
                    }),
                    RowAction::new("Start Hotspot", {
                        let st = Rc::clone(&st);
                        move || st.start_hotspot_profile_draft()
                    }),
                ];
                if !is_builtin && !is_new {
                    let dl = Rc::clone(&dl);
                    actions.push(
                        RowAction::new("Delete profile", move || dl.delete_hotspot_profile_draft()).destructive(),
                    );
                }
                let cn = Rc::clone(&cn);
                actions.push(RowAction::new("Cancel", move || Ok(cn.cancel_hotspot_profile_draft())));
                Ok(vec![Row::new(
                    "Apply hotspot profile",
                    "Saved profiles appear immediately in the Top Bar Wi-Fi flyout for 1-click launching",
                    actions,
                    "network-wireless-hotspot-symbolic",
                )])
            }),
            NOTHING_HERE,
            "",
        ));
        out
    }

    /// Dynamic Internet Sharing controls tailored to Wi-Fi, Thunderbolt, USB, Ethernet, or Bluetooth PAN.
    #[allow(clippy::too_many_lines)] // clear per-adapter sharing form layout
    pub fn share_setup_controls(self: &Rc<Self>) -> Vec<Control> {
        let target = self.share_draft.borrow().target.clone();
        if target.is_empty() {
            return Vec::new();
        }
        let is_wifi = target.starts_with("wifi:");
        let p = || Rc::clone(self);
        let mut out: Vec<Control> = Vec::new();

        let (read_name, write_name) = (p(), p());
        out.push(draft_text(
            if is_wifi { "Network name (SSID)" } else { "Share name (optional)" },
            get(move || Ok(read_name.share_draft.borrow().name.clone())),
            set(move |v: String| {
                write_name.share_draft.borrow_mut().name = v;
                Ok(())
            }),
            if is_wifi { "NeoDesk-Host (empty = automatic)" } else { "Empty = automatic adapter name" },
            "",
        ));

        if is_wifi {
            let (read_sec, write_sec) = (p(), p());
            out.push(choice(
                "Wi-Fi security",
                get(|| Ok(options(&SHARE_WIFI_SECURITY))),
                get(move || Ok(read_sec.share_draft.borrow().security.clone())),
                set(move |v: String| {
                    write_sec.share_draft.borrow_mut().security = v;
                    Ok(())
                }),
                "",
            ));
            let (read_pw, write_pw) = (p(), p());
            out.push(draft_secret_text(
                "Wi-Fi passphrase",
                get(move || Ok(read_pw.share_draft.borrow().passphrase.clone())),
                set(move |v: String| {
                    write_pw.share_draft.borrow_mut().passphrase = v;
                    Ok(())
                }),
                "8–63 characters (leave blank to auto-generate)",
                "Ignored when Wi-Fi security is set to Open",
            ));
            let (read_band, write_band) = (p(), p());
            out.push(choice(
                "Wi-Fi band",
                get(|| Ok(options(&SHARE_WIFI_BANDS))),
                get(move || Ok(read_band.share_draft.borrow().band.clone())),
                set(move |v: String| {
                    write_band.share_draft.borrow_mut().band = v;
                    Ok(())
                }),
                "",
            ));
            let (read_hide, write_hide) = (p(), p());
            out.push(toggle(
                "Hide network name (stealth SSID)",
                get(move || Ok(read_hide.share_draft.borrow().hidden_ssid)),
                set(move |v| {
                    write_hide.share_draft.borrow_mut().hidden_ssid = v;
                    Ok(())
                }),
                "Devices must type the network name manually to join",
            ));
            let (read_iso, write_iso) = (p(), p());
            out.push(toggle(
                "Isolate connected Wi-Fi devices",
                get(move || Ok(read_iso.share_draft.borrow().ap_isolation)),
                set(move |v| {
                    write_iso.share_draft.borrow_mut().ap_isolation = v;
                    Ok(())
                }),
                "Prevents guest Wi-Fi devices from communicating directly with each other",
            ));
        }

        let (read_access, write_access) = (p(), p());
        out.push(choice(
            "Access level & privacy",
            get(|| Ok(options(&SHARE_ACCESS_LEVELS))),
            get(move || Ok(read_access.share_draft.borrow().access_level.clone())),
            set(move |v: String| {
                write_access.share_draft.borrow_mut().access_level = v;
                Ok(())
            }),
            "Controls the enforced firewalld zone for devices sharing this connection",
        ));

        if !is_wifi {
            let (read_sub, write_sub) = (p(), p());
            out.push(draft_text(
                "Custom subnet (optional)",
                get(move || Ok(read_sub.share_draft.borrow().subnet.clone())),
                set(move |v: String| {
                    write_sub.share_draft.borrow_mut().subnet = v;
                    Ok(())
                }),
                "10.42.0.1/24 (empty = automatic DHCP subnet)",
                "",
            ));
        }

        let (start_p, cancel_p) = (p(), p());
        out.push(rows(
            "Apply sharing",
            get(move || {
                let (s, c) = (Rc::clone(&start_p), Rc::clone(&cancel_p));
                Ok(vec![Row::new(
                    "Start sharing Internet",
                    "Starts DHCP, DNS & NAT routing over the selected adapter with your chosen privacy level",
                    vec![
                        RowAction::new("Start sharing", move || s.start_share_draft()),
                        RowAction::new("Cancel", move || Ok(c.cancel_share_draft())),
                    ],
                    "network-transmit-receive-symbolic",
                )])
            }),
            NOTHING_HERE,
            "",
        ));
        out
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
        let (vpn_import, vpn_kind_get, vpn_kind_set, vpn_form) = (p(), p(), p(), p());
        let (share_active, share_opts, share_get, share_set, share_form) = (p(), p(), p(), p(), p());
        let (hp_opts, hp_get, hp_set, hp_form) = (p(), p(), p(), p());
        let (ab_get, ab_set, ab_updated, ab_allow, ab_rows) = (p(), p(), p(), p(), p());
        let has_wifi = self.service().is_ok_and(|s| !s.wifi_adapters().is_empty() || !s.networks().is_empty());
        let mut current_controls = vec![
            info("Active network", get(move || active_net.active_network_text())),
            info("IP & DNS", get(move || active_addr.active_addressing_text())),
            choice(
                "Network profile",
                get(|| Ok(options(&ACTIVE_PROFILE_LABELS))),
                get(move || prof_get.active_profile_zone()),
                set(move |v: String| prof_set.set_active_profile_zone(&v)),
                "Controls firewalld zone: Public finds printers and hides shared files; Private allows home sharing",
            ),
        ];
        if has_wifi {
            current_controls.push(info("Wi-Fi password", get(move || pw_info.active_wifi_password_text())));
            current_controls.push(action(
                "Show Wi-Fi password",
                get(move || pw_toggle.toggle_active_wifi_password().map(Some)),
                "Shows or hides the current Wi-Fi network's passphrase above (use the bar Wi-Fi menu for a scannable QR code)",
                false,
            ));
            current_controls.push(action(
                "Copy Wi-Fi password",
                get(move || pw_copy.copy_active_wifi_password().map(Some)),
                "Copies the current Wi-Fi network's passphrase to the clipboard",
                false,
            ));
        }
        current_controls.push(info("Internet speed", get(move || Ok(speed_info.speed_status.borrow().clone()))));
        current_controls.push(action(
            "Run Internet speed test",
            get(move || speed_run.run_speed_test().map(Some)),
            "Measures download, upload, ping and jitter over your active connection",
            false,
        ));
        let mut sections = vec![
            Section::new("Current connection", current_controls),
            Section::new(
                "Ad blocker",
                vec![
                    toggle(
                        "Ad blocker",
                        get(move || Ok(ab_get.adblock_enabled())),
                        set(move |enabled| ab_set.set_adblock_enabled(enabled)),
                        "Blocks ads and trackers across every app and on hotspot devices",
                    ),
                    info("Block list updated", get(move || Ok(ab_updated.adblock_updated_text()))),
                    text(
                        "Allow a site",
                        get(|| Ok(String::new())),
                        set(move |site: String| ab_allow.allow_adblock_site(&site)),
                        "shop.example.com",
                        "Enter a site name or web address so it is never blocked",
                    ),
                    rows("Allowed sites", get(move || Ok(ab_rows.adblock_allowed_rows())), "No allowed sites", ""),
                ],
            ),
        ];
        if has_wifi {
            sections.push(Section::new(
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
            ));
        }
        sections.extend([
            Section::new(
                "Wired",
                vec![rows("Wired connections", get(move || wired.wired_rows()), "No wired adapter", "")],
            ),
            Section::new(
                "VPN",
                vec![
                    rows("VPNs", get(move || vpns.vpn_rows()), "No VPN set up", ""),
                    file_text(
                        "Import a VPN file",
                        get(|| Ok(String::new())),
                        set(move |path: String| vpn_import.import_vpn(&path)),
                        "~/Downloads/office.ovpn",
                        "OpenVPN (.ovpn), WireGuard (.conf), or Cisco (.pcf) — click Browse… or enter a path",
                        "Choose VPN Profile",
                        &["*.ovpn", "*.conf", "*.pcf"],
                    ),
                    choice(
                        "Add a VPN connection",
                        get(|| Ok(options(&VPN_SETUP_KINDS))),
                        get(move || Ok(vpn_kind_get.vpn_draft.borrow().kind.clone())),
                        set(move |kind: String| {
                            vpn_kind_set.set_vpn_kind(&kind);
                            Ok(())
                        }),
                        "Guided setup for WireGuard, OpenVPN, IKEv2, L2TP/IPsec, Cisco AnyConnect, GlobalProtect, Pulse, Fortinet, VPNC & PPTP",
                    ),
                    group(
                        "VPN setup",
                        get(move || Ok(vpn_form.vpn_setup_controls())),
                        "Pick a VPN type above or import a profile file to get started",
                        "",
                    ),
                ],
            ),
            Section::new(
                "Internet sharing",
                vec![
                    rows(
                        "Active shared connections",
                        get(move || share_active.active_share_rows()),
                        "Not sharing Internet",
                        "",
                    ),
                    choice(
                        "Share Internet over",
                        get(move || share_opts.share_adapter_options()),
                        get(move || Ok(share_get.share_draft.borrow().target.clone())),
                        set(move |target: String| {
                            share_set.set_share_target(&target);
                            Ok(())
                        }),
                        "Share your active Internet connection via another Wi-Fi card, Thunderbolt PC-to-PC cable, USB / USB-C adapter, Ethernet NIC, or Bluetooth tethering",
                    ),
                    group(
                        "Sharing options",
                        get(move || Ok(share_form.share_setup_controls())),
                        "Choose an adapter above to set security, privacy & access levels and start sharing",
                        "",
                    ),
                    choice(
                        "Hotspot profiles",
                        get(move || hp_opts.hotspot_profile_options()),
                        get(move || Ok(hp_get.hotspot_profile_sel.borrow().clone())),
                        set(move |id: String| hp_set.select_hotspot_profile(&id)),
                        "Save & call reusable profiles (Guest with limits & isolation, Private with full permissions & max speed, or create new custom profiles)",
                    ),
                    group(
                        "Hotspot profile settings",
                        get(move || Ok(hp_form.hotspot_profile_controls())),
                        "Select Guest, Private, or + Create new hotspot profile… above to customize limits & thresholds",
                        "",
                    ),
                ],
            ),
            Section::new(
                "Login pages",
                vec![action(
                    "Open the Wi-Fi login page",
                    get(move || portal.open_portal().map(Some)),
                    "For hotel, café and airport networks that ask you to sign in",
                    false,
                )],
            ),
        ]);
        sections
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
        let (hidden, set_hidden, join) = (p(), p(), p());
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
                "Hidden networks",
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
        let page = NetworkPage::with_adblock(
            Some(Rc::clone(&network) as Rc<dyn NetworkService>),
            open,
            None,
            adblock::Files::below(std::path::Path::new("/nonexistent/neodesk-adblock-test")),
            Rc::new(|_| Ok((0, String::new()))),
        );
        (page, network, opened)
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
        assert_eq!(office.detail, "Not connected · OpenVPN");
        assert_eq!(run(&action_of(&office, "Connect"), ""), "Connecting Office…");
        assert_eq!(*network.calls.borrow(), [Call::Toggle(VPN_UUID.into())]);
        let _ = action_of(&row(&spec, "VPNs", "Office"), "Disconnect");
        assert!(action_of(&office, "Remove").destructive);
        assert_eq!(run(&action_of(&office, "Remove"), ""), "Removing Office…");
        assert_eq!(network.calls.borrow().last(), Some(&Call::DeleteConnection(VPN_UUID.into())));
        change(&control(&spec, "Wi-Fi"), "false").unwrap();
        assert_eq!(read(&control(&spec, "Wi-Fi")), Ok("false".to_owned()));
    }

    #[test]
    fn guided_vpn_setup_covers_all_protocols_and_wireguard_keygen() {
        let (page, network, _) = page();
        let spec = page.spec();
        assert!(page.vpn_setup_controls().is_empty());

        // Select WireGuard, generate keypair, fill remaining fields, create profile.
        change(&control(&spec, "Add a VPN connection"), "wireguard").unwrap();
        let wg_controls = page.vpn_setup_controls();
        let find = |controls: &[Control], label: &str| {
            controls.iter().find(|c| c.label() == label).unwrap_or_else(|| panic!("missing {label}")).clone()
        };
        change(&find(&wg_controls, "Connection name"), "Home WG").unwrap();
        change(&find(&wg_controls, "Server / Gateway"), "vpn.home.test").unwrap();
        change(&find(&wg_controls, "Local IP address"), "10.0.0.2/24").unwrap();
        let gen_row = &rows_of(&find(&wg_controls, "WireGuard keypair"))[0];
        assert!(run(&action_of(gen_row, "Generate keypair"), "").contains("FAKE_WG_PUBLIC_KEY="));
        assert_eq!(read(&find(&wg_controls, "Private key")), Ok("FAKE_WG_PRIVATE_KEY=".to_owned()));
        change(&find(&wg_controls, "Server public key"), "SERVER_KEY=").unwrap();
        change(&find(&wg_controls, "Split tunnel (VPN resources only)"), "true").unwrap();
        let save_row = &rows_of(&find(&wg_controls, "Finish setup"))[0];
        assert_eq!(run(&action_of(save_row, "Create VPN connection"), ""), "Created VPN 'Home WG'");
        assert!(page.vpn_setup_controls().is_empty());
        assert!(network.calls.borrow().iter().any(|c| matches!(
            c,
            Call::CreateVpn(s) if s.kind == "wireguard" && s.name == "Home WG" && s.split_tunnel
        )));

        // Every supported protocol renders its tailored form cleanly and cancels cleanly.
        for kind in [
            "openvpn",
            "ikev2",
            "l2tp",
            "openconnect-anyconnect",
            "openconnect-gp",
            "openconnect-pulse",
            "openconnect-fortinet",
            "vpnc",
            "pptp",
        ] {
            change(&control(&spec, "Add a VPN connection"), kind).unwrap();
            let controls = page.vpn_setup_controls();
            assert!(controls.iter().any(|c| c.label() == "Connection name"), "{kind}");
            assert!(controls.iter().any(|c| c.label() == "Server / Gateway"), "{kind}");
            assert!(controls.iter().any(|c| c.label() == "Finish setup"), "{kind}");
        }
        let controls = page.vpn_setup_controls();
        let cancel_row = &rows_of(&find(&controls, "Finish setup"))[0];
        assert_eq!(run(&action_of(cancel_row, "Cancel"), ""), "VPN setup canceled");
        assert!(page.vpn_setup_controls().is_empty());
    }

    #[test]
    fn internet_sharing_covers_wifi_thunderbolt_usb_ethernet_bluetooth_and_stop() {
        let (page, network, _) = page();
        let spec = page.spec();
        assert!(page.share_setup_controls().is_empty());
        let opts = options_of(&control(&spec, "Share Internet over"));
        assert!(opts.iter().any(|(k, _)| k == "wifi:wlan0"));
        assert!(opts.iter().any(|(k, _)| k == "thunderbolt:thunderbolt0"));
        assert!(opts.iter().any(|(k, _)| k == "usb:enp66s0u2u4"));
        assert!(opts.iter().any(|(k, _)| k == "ethernet:eth0"));
        assert!(opts.iter().any(|(k, _)| k == "bluetooth:hci0"));

        let find = |controls: &[Control], label: &str| {
            controls.iter().find(|c| c.label() == label).unwrap_or_else(|| panic!("missing {label}")).clone()
        };

        // 1. Share over Thunderbolt PC-to-PC with isolated privacy level
        change(&control(&spec, "Share Internet over"), "thunderbolt:thunderbolt0").unwrap();
        let tb_controls = page.share_setup_controls();
        assert_eq!(read(&find(&tb_controls, "Access level & privacy")), Ok("isolated".to_owned()));
        change(&find(&tb_controls, "Access level & privacy"), "lan").unwrap();
        change(&find(&tb_controls, "Custom subnet (optional)"), "10.42.9.1/24").unwrap();
        let apply_row = &rows_of(&find(&tb_controls, "Apply sharing"))[0];
        assert!(run(&action_of(apply_row, "Start sharing"), "").contains("thunderbolt0"));
        assert!(page.share_setup_controls().is_empty());
        assert!(network.calls.borrow().iter().any(|c| matches!(
            c,
            Call::StartSharing(s) if s.target == "thunderbolt:thunderbolt0" && s.access_level == "lan"
        )));

        // Active shared list shows the new share with destructive Stop sharing
        let active = rows_of(&control(&spec, "Active shared connections"));
        assert_eq!(active.len(), 1);
        let stop = action_of(&active[0], "Stop sharing");
        assert!(stop.destructive);
        assert!(run(&stop, "").contains("Stopped sharing"));
        assert!(rows_of(&control(&spec, "Active shared connections")).is_empty());

        // 2. Wi-Fi sharing exposes security, passphrase, band, stealth SSID & client isolation
        change(&control(&spec, "Share Internet over"), "wifi:wlan0").unwrap();
        let wifi_controls = page.share_setup_controls();
        assert!(wifi_controls.iter().any(|c| c.label() == "Wi-Fi security"));
        assert!(wifi_controls.iter().any(|c| c.label() == "Hide network name (stealth SSID)"));
        assert!(wifi_controls.iter().any(|c| c.label() == "Isolate connected Wi-Fi devices"));

        // 3. Bluetooth & USB sharing render cleanly and cancel cleanly
        for target in ["usb:enp66s0u2u4", "bluetooth:hci0"] {
            change(&control(&spec, "Share Internet over"), target).unwrap();
            let controls = page.share_setup_controls();
            assert!(controls.iter().any(|c| c.label() == "Access level & privacy"), "{target}");
            assert!(controls.iter().any(|c| c.label() == "Apply sharing"), "{target}");
        }
        let controls = page.share_setup_controls();
        let cancel_row = &rows_of(&find(&controls, "Apply sharing"))[0];
        assert_eq!(run(&action_of(cancel_row, "Cancel"), ""), "Internet sharing setup canceled");
        assert!(page.share_setup_controls().is_empty());
    }

    #[test]
    fn hotspot_profiles_edit_guest_private_and_create_custom_with_limits() {
        let (page, network, _) = page();
        let spec = page.spec();
        assert!(page.hotspot_profile_controls().is_empty());

        let opts = options_of(&control(&spec, "Hotspot profiles"));
        assert!(opts.iter().any(|(k, l)| k == "guest" && l.contains("Guest")));
        assert!(opts.iter().any(|(k, l)| k == "private" && l.contains("Private")));
        assert!(opts.iter().any(|(k, _)| k == "__new__"));

        let find = |controls: &[Control], label: &str| {
            controls.iter().find(|c| c.label() == label).unwrap_or_else(|| panic!("missing {label}")).clone()
        };

        // Selecting Guest preloads isolated limits (25/10 Mbps, 5 devices, 120m)
        change(&control(&spec, "Hotspot profiles"), "guest").unwrap();
        let guest_controls = page.hotspot_profile_controls();
        assert_eq!(read(&find(&guest_controls, "Download speed limit (Mbps)")), Ok("25".to_owned()));
        assert_eq!(read(&find(&guest_controls, "Upload speed limit (Mbps)")), Ok("10".to_owned()));
        assert_eq!(read(&find(&guest_controls, "Hotspot access level & privacy")), Ok("isolated".to_owned()));

        // Selecting Private preloads trusted full-speed settings
        change(&control(&spec, "Hotspot profiles"), "private").unwrap();
        let priv_controls = page.hotspot_profile_controls();
        assert_eq!(read(&find(&priv_controls, "Download speed limit (Mbps)")), Ok("0".to_owned()));
        assert_eq!(read(&find(&priv_controls, "Hotspot access level & privacy")), Ok("trusted".to_owned()));
        let priv_act = &rows_of(&find(&priv_controls, "Profile actions"))[0];
        assert!(run(&action_of(priv_act, "Start Hotspot"), "").contains("Private Hotspot"));

        // Creating, saving, then deleting a custom profile with custom thresholds
        change(&control(&spec, "Hotspot profiles"), "__new__").unwrap();
        let new_controls = page.hotspot_profile_controls();
        change(&find(&new_controls, "Profile name"), "Gaming LAN").unwrap();
        change(&find(&new_controls, "Hotspot network name (SSID)"), "NeoDesk-LAN").unwrap();
        change(&find(&new_controls, "Download speed limit (Mbps)"), "150").unwrap();
        change(&find(&new_controls, "Upload speed limit (Mbps)"), "75").unwrap();
        change(&find(&new_controls, "Max connected devices"), "4").unwrap();
        let save_row = &rows_of(&find(&new_controls, "Profile actions"))[0];
        assert_eq!(run(&action_of(save_row, "Save profile"), ""), "Saved hotspot profile 'Gaming LAN'");
        assert!(network.calls.borrow().contains(&Call::SaveHotspotProfile("gaming-lan".into())));

        change(&control(&spec, "Hotspot profiles"), "gaming-lan").unwrap();
        let custom_controls = page.hotspot_profile_controls();
        let custom_act = &rows_of(&find(&custom_controls, "Profile actions"))[0];
        assert!(action_of(custom_act, "Delete profile").destructive);
        assert_eq!(run(&action_of(custom_act, "Delete profile"), ""), "Deleted hotspot profile 'Gaming LAN'");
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

    #[test]
    fn ad_blocker_switch_updated_date_and_allowed_sites_reach_adblock_core() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let files = adblock::Files::below(&root);
        let calls: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let calls_run = Rc::clone(&calls);
        let root_run = root.clone();
        let runner: AdblockRunner = Rc::new(move |argv: &[String]| {
            let tail: Vec<String> = argv.iter().skip(argv.len().saturating_sub(2)).cloned().collect();
            calls_run.borrow_mut().push(tail.clone());
            let enabled_link = root_run.join("etc/systemd/system/sockets.target.wants/neodesk-adblock.socket");
            let allowed_file = adblock::Files::below(&root_run).allowed();
            match tail.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["adblock", "on"] => {
                    std::fs::create_dir_all(enabled_link.parent().unwrap()).unwrap();
                    std::fs::write(&enabled_link, "").unwrap();
                }
                ["adblock", "off"] => {
                    let _ = std::fs::remove_file(&enabled_link);
                }
                ["adblock-allow", site] => {
                    std::fs::create_dir_all(allowed_file.parent().unwrap()).unwrap();
                    let mut cur = std::fs::read_to_string(&allowed_file).unwrap_or_default();
                    cur.push_str(site);
                    cur.push('\n');
                    std::fs::write(&allowed_file, cur).unwrap();
                }
                ["adblock-disallow", site] => {
                    let cur = std::fs::read_to_string(&allowed_file).unwrap_or_default();
                    let next = cur.lines().filter(|l| l.trim() != *site).collect::<Vec<_>>().join("\n");
                    std::fs::write(&allowed_file, next).unwrap();
                }
                _ => {}
            }
            Ok((0, String::new()))
        });
        let network = Rc::new(FakeNetwork::default());
        let (open, _) = recording();
        let page = NetworkPage::with_adblock(Some(network as Rc<dyn NetworkService>), open, None, files, runner);
        let spec = page.spec();

        assert_eq!(read(&control(&spec, "Ad blocker")), Ok("false".to_owned()));
        assert_eq!(read(&control(&spec, "Block list updated")), Ok("Not available".to_owned()));
        assert!(rows_of(&control(&spec, "Allowed sites")).is_empty());

        let packaged = root.join("usr/share/neodesk/adblock/blocked");
        std::fs::create_dir_all(packaged.parent().unwrap()).unwrap();
        std::fs::write(&packaged, "# date: 2026-12-30T12:00:00Z\nads.example\n").unwrap();
        let made = adblock::Files::below(&root).status().list_date.unwrap();
        assert_eq!(read(&control(&spec, "Block list updated")), Ok(made));

        change(&control(&spec, "Ad blocker"), "true").unwrap();
        assert_eq!(read(&control(&spec, "Ad blocker")), Ok("true".to_owned()));
        change(&control(&spec, "Ad blocker"), "false").unwrap();
        assert_eq!(read(&control(&spec, "Ad blocker")), Ok("false".to_owned()));

        // Empty text is a no-op; invalid host reports user-friendly validation error without calling helper.
        change(&control(&spec, "Allow a site"), "   ").unwrap();
        let err = change(&control(&spec, "Allow a site"), "not a site").unwrap_err();
        assert!(err.0.contains("not a web address"), "{err:?}");

        change(&control(&spec, "Allow a site"), "https://Shop.Example.COM/cart").unwrap();
        let allowed_rows = rows_of(&control(&spec, "Allowed sites"));
        assert_eq!(allowed_rows.len(), 1);
        assert_eq!(allowed_rows[0].title, "shop.example.com");
        let rm = action_of(&allowed_rows[0], "Remove");
        assert!(rm.destructive);
        assert_eq!(run(&rm, ""), "Removed shop.example.com from allowed sites");
        assert!(rows_of(&control(&spec, "Allowed sites")).is_empty());

        assert_eq!(
            *calls.borrow(),
            vec![
                vec!["adblock".to_owned(), "on".to_owned()],
                vec!["adblock".to_owned(), "off".to_owned()],
                vec!["adblock-allow".to_owned(), "shop.example.com".to_owned()],
                vec!["adblock-disallow".to_owned(), "shop.example.com".to_owned()],
            ]
        );
    }
}
