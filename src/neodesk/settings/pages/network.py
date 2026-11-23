"""Settings, Network page: Wi-Fi, wired, VPN and login pages; per-connection addressing, privacy and proxy."""

import functools

from neodesk import launching
from neodesk.settings import controls as c
from neodesk.settings.backends import network as net

IP_METHODS = {
    4: [("auto", "Automatic (DHCP)"), ("manual", "Fixed address"), ("disabled", "Off")],
    6: [("auto", "Automatic"), ("manual", "Fixed address"), ("disabled", "Off")],
}
METERED_LABELS = [("unknown", "Decide automatically"), ("yes", "Metered"), ("no", "Not metered")]
MAC_LABELS = [
    ("", "NetworkManager's default"),
    ("permanent", "The adapter's own"),
    ("stable", "A fixed random one for this network"),
    ("random", "A new random one each time"),
]
SERVICE_MISSING = "NetworkManager is not running (systemctl start NetworkManager)"
NO_SELECTION = net.Details(False, "unknown", "", "", net.IpConfig("auto"), net.IpConfig("auto"))  # noqa: FBT003


def parse_fixed(text: str) -> net.ManualIp:
    """``address/prefix, gateway, dns dns …`` as typed (gateway and DNS optional)."""
    parts = [p.strip() for p in text.split(",")]
    return net.ManualIp(parts[0], parts[1] if len(parts) > 1 else "", " ".join(parts[2:]))


def format_fixed(manual: net.ManualIp | None) -> str:
    """The inverse of :func:`parse_fixed`."""
    if manual is None:
        return ""
    return ", ".join(p for p in (manual.address, manual.gateway, *manual.dns.split()) if p)


class NetworkPage:
    """The page's settings and their backend (None: NetworkManager is not running)."""

    def __init__(self, backend: net.Network | None) -> None:
        """Bind the page."""
        self.backend = backend
        self.selected = ""  # uuid of the connection the Advanced section edits
        self.hidden_ssid = ""

    @property
    def service(self) -> net.Network:
        """The backend (the full page is only built when it exists)."""
        if self.backend is None:
            raise c.SettingError(SERVICE_MISSING)
        return self.backend

    # Basic ---------------------------------------------------------------------------------------------------

    def network_rows(self) -> list[c.Row]:
        """Networks in range with what can be done with each."""
        rows = []
        for network in self.service.networks():
            forget = c.RowAction("Forget", c.ignoring_text(self.service.forget, network.ssid), destructive=True)
            if network.active:
                detail, actions = "Connected", [forget]
            elif network.saved:
                detail = f"Saved · {network.strength}%"
                actions = [c.RowAction("Connect", c.ignoring_text(self.service.connect_wifi, network.ssid)), forget]
            elif network.secured:
                detail = f"Secured · {network.strength}%"
                connect = functools.partial(self.service.connect_wifi, network.ssid)
                actions = [c.RowAction("Connect", connect, text_hint="Password", secret=True)]
            else:
                detail = f"Open · {network.strength}%"
                actions = [c.RowAction("Connect", c.ignoring_text(self.service.connect_wifi, network.ssid))]
            icon = "network-wireless-encrypted-symbolic" if network.secured else "network-wireless-symbolic"
            rows.append(c.Row(network.ssid, detail, actions, icon))
        return rows

    def wired_rows(self) -> list[c.Row]:
        """Wired adapters."""
        return [c.Row(iface, state, (), "network-wired-symbolic") for iface, state in self.service.wired()]

    def vpn_rows(self) -> list[c.Row]:
        """VPN connections with Connect/Disconnect."""
        return [
            c.Row(
                v.name,
                "Connected" if v.active else "Not connected",
                [c.RowAction("Disconnect" if v.active else "Connect", c.ignoring_text(self.service.toggle, v.uuid))],
                "network-vpn-symbolic",
            )
            for v in self.service.vpns()
        ]

    def open_portal(self) -> str:
        """Open the network's login page in the browser."""
        try:
            launching.open_target(net.PORTAL_PAGE)
        except OSError as err:  # no browser could start: say so rather than fail the button
            msg = f"the login page could not be opened: {err}"
            raise c.SettingError(msg) from err
        return "Opened the login page" if self.service.portal() else "No login page detected; opened a test page anyway"

    # Advanced ------------------------------------------------------------------------------------------------

    def connections(self) -> list[tuple[str, str]]:
        """Saved connections to edit."""
        return [("", "Choose a connection"), *((p.uuid, p.name) for p in self.service.profiles())]

    def select(self, uuid: str) -> None:
        """Edit ``uuid`` in the Advanced section."""
        self.selected = uuid

    def uuid(self) -> str:
        """The connection being edited."""
        if not self.selected:
            msg = "choose a connection first"
            raise c.SettingError(msg)
        return self.selected

    def details(self) -> net.Details:
        """The selected connection's settings (defaults while none is chosen)."""
        return self.service.details(self.selected) if self.selected else NO_SELECTION

    def ip(self, family: int) -> net.IpConfig:
        """The selected connection's addressing."""
        details = self.details()
        return details.ip4 if family == net.IPV4 else details.ip6

    def set_ip_method(self, family: int, method: str) -> None:
        """Switch between automatic and off (a fixed address is typed below)."""
        if method == "manual":
            msg = "type the fixed address below to switch to it"
            raise c.SettingError(msg)
        self.service.set_ip(self.uuid(), family, method)

    def set_fixed(self, family: int, text: str) -> None:
        """Use a fixed address (``address/prefix, gateway, dns …``); empty for automatic."""
        if not text.strip():
            self.service.set_ip(self.uuid(), family, "auto")
            return
        self.service.set_ip(self.uuid(), family, "manual", parse_fixed(text))

    def join_hidden(self, password: str) -> str:
        """Join the hidden network named above."""
        if not self.hidden_ssid:
            msg = "type the hidden network's name first"
            raise c.SettingError(msg)
        return self.service.connect_wifi(self.hidden_ssid, password, hidden=True)

    def set_hidden_ssid(self, ssid: str) -> None:
        """Remember the hidden network's name for Join."""
        self.hidden_ssid = ssid.strip()

    def hidden_rows(self) -> list[c.Row]:
        """The Join row for the hidden network."""
        join = c.RowAction("Join", self.join_hidden, text_hint="Password (empty if open)", secret=True)
        return [c.Row(self.hidden_ssid or "Type its name above", "", [join])]

    def import_vpn(self, path: str) -> None:
        """Import a VPN file (an empty field does nothing)."""
        if path.strip():
            self.service.import_vpn(path)

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Wi-Fi",
                [
                    c.Toggle("Wi-Fi", self.service.wifi_enabled, self.service.set_wifi_enabled),
                    c.Rows("Networks", self.network_rows, "No networks in range"),
                ],
            ),
            c.Section("Wired", [c.Rows("Wired connections", self.wired_rows, "No wired adapter")]),
            c.Section("VPN", [c.Rows("VPNs", self.vpn_rows, "No VPN set up")]),
            c.Section(
                "Login pages",
                [
                    c.Action(
                        "Open the Wi-Fi login page",
                        self.open_portal,
                        "For hotel, café and airport networks that ask you to sign in",
                    )
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "Connection",
                [
                    c.Choice("Connection to change", self.connections, lambda: self.selected, self.select),
                    c.Choice(
                        "IPv4", lambda: IP_METHODS[4], lambda: self.ip(4).method, lambda v: self.set_ip_method(4, v)
                    ),
                    c.Text(
                        "Fixed IPv4 address",
                        lambda: format_fixed(self.ip(4).manual),
                        lambda v: self.set_fixed(4, v),
                        placeholder="192.168.1.20/24, 192.168.1.1, 1.1.1.1",
                        description="Address/prefix, then gateway and DNS servers; empty for automatic",
                    ),
                    c.Choice(
                        "IPv6", lambda: IP_METHODS[6], lambda: self.ip(6).method, lambda v: self.set_ip_method(6, v)
                    ),
                    c.Text(
                        "Fixed IPv6 address",
                        lambda: format_fixed(self.ip(6).manual),
                        lambda v: self.set_fixed(6, v),
                        placeholder="2001:db8::20/64, 2001:db8::1",
                    ),
                    c.Toggle(
                        "Join automatically",
                        lambda: self.details().autoconnect,
                        lambda v: self.service.set_autoconnect(self.uuid(), v),
                    ),
                    c.Choice(
                        "Metered",
                        lambda: METERED_LABELS,
                        lambda: self.details().metered,
                        lambda v: self.service.set_metered(self.uuid(), v),
                    ),
                    c.Choice(
                        "Wi-Fi hardware address",
                        lambda: MAC_LABELS,
                        lambda: self.details().mac_policy,
                        lambda v: self.service.set_mac_policy(self.uuid(), v),
                        "A random address makes this computer harder to track between networks",
                    ),
                    c.Text(
                        "Proxy configuration URL",
                        lambda: self.details().proxy,
                        lambda v: self.service.set_proxy(self.uuid(), v),
                        placeholder="http://proxy.example/proxy.pac",
                        description="Empty for no proxy",
                    ),
                ],
            ),
            c.Section(
                "Hidden and imported networks",
                [
                    c.Text("Hidden network name", lambda: self.hidden_ssid, self.set_hidden_ssid),
                    c.Rows("Join it", self.hidden_rows),
                    c.Text(
                        "Import a VPN file",
                        lambda: "",
                        self.import_vpn,
                        placeholder="~/Downloads/office.ovpn",
                        description="OpenVPN .ovpn or WireGuard .conf",
                    ),
                ],
            ),
        ]

    def unavailable(self) -> list[c.Section]:
        """What the page shows when NetworkManager is not running."""
        return [c.Section("Not available", [c.Info("Status", lambda: SERVICE_MISSING)])]

    def spec(self) -> c.PageSpec:
        """The page (a notice when NetworkManager is not running)."""
        icon = "network-wireless-symbolic"
        if self.backend is None:
            return c.PageSpec("network", "Network", icon, self.unavailable)
        return c.PageSpec("network", "Network", icon, self.basic, self.advanced)
