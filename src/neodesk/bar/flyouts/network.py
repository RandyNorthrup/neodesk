"""The Wi-Fi and VPN flyout of the network item, recreated from desktop-menus' wifi-menu.

wifi-menu was a front end for networkmanager-dmenu; this does the same work with NetworkManager's own library, in
the bar's process, keeping every row, label, order and notification:

  WI-FI NETWORKS  the strongest access point of each network (and the one in use), its security, band and signal
  VPN             VPN and WireGuard profiles; choose one to connect or disconnect
  WIRED           wired profiles, without those bound to links inside the machine (the T2 bridge Touch ID uses:
                  one click on it would take Touch ID down; it is not offered to forget either)
  ACTIONS         rescan, show the current password, saved connections, network settings, forget a saved
                  connection, Wi-Fi on/off, and the login page of a hotel or café network

What networkmanager-dmenu asked with fuzzel (which of two profiles, which one to forget, are you sure) is asked in
flyouts of the same style, and a new network's password is asked by NeoDesk's own password agent, as
NetworkManager asks for every other secret. The flyout follows NetworkManager while it is open.
"""

import shlex
import shutil
import uuid
from collections import Counter
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from time import localtime, strftime

from gi.repository import Gio, GLib

from neodesk import launching
from neodesk.bar.flyouts.frame import Action, Anchor, Column, Item, Menu, MenuSpec, Section
from neodesk.bar.notify import Notify, Urgency
from neodesk.settings.backends.network import (
    NM,
    PORTAL_PAGE,
    NMAccessPoint,
    NMActiveConnection,
    NMClient,
    NMConnection,
    NMDevice,
)

NAME = "wifi-menu"
TITLE, PLACEHOLDER = "Wi-Fi & VPN", "Search Wi-Fi & VPN"
SYS_NET = Path("/sys/class/net")
INTERNAL_PRODUCTS = ("T2 Controller", "iBridge")  # USB product names of machine-internal network links
REVEAL_KEY_COMMAND = (
    "kitty --hold nmcli device wifi show-password"  # networkmanager-dmenu's [dmenu_passphrase] show_pass
)
EDITOR = "nm-connection-editor"  # [editor] gui
TERMINAL = "kitty"  # [editor] terminal
RESCAN_DELAY_S = 5  # [nmdm] rescan_delay
NOTIFY_TIMEOUT_MS = 5000  # networkmanager-dmenu's default notification_timeout
ACTIVATION_WAIT_S = 30
BAND_24_LIMIT, BAND_5_LIMIT = 3000, 5925
VPN_TYPES = {
    "openvpn": "OpenVPN",
    "openconnect": "OpenConnect",
    "vpnc": "Cisco IPsec",
    "l2tp": "L2TP",
    "pptp": "PPTP",
    "strongswan": "IPsec",
    "fortisslvpn": "Fortinet",
    "sstp": "SSTP",
}
COLUMNS = [
    Column("type", dim=True),
    Column("name", name=True),
    Column("detail", dim=True),
    Column("band", align="end", dim=True),
    Column("signal", meter=True),
]
NETWORK_HEADERS = {"type": "Type", "name": "Network", "detail": "Security", "band": "Band", "signal": "Signal"}
VPN_HEADERS = {"type": "Type", "name": "Profile", "detail": "Protocol", "band": "", "signal": "Status"}
WIRED_HEADERS = {"type": "Type", "name": "Profile", "detail": "", "band": "", "signal": "Status"}
PORTAL_FIRST, PORTAL_LATER = -1.0, 1.5
OTHER_PROFILES = (
    9  # where wifi-menu sorted rows it had no label for  # where the login-page action sorts, with and without internet
)


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def internal_links(sys_net: Path = SYS_NET) -> tuple[set[str], set[str]]:
    """Interface names and MAC addresses of links internal to the machine."""
    names, macs = set(), set()
    if sys_net.is_dir():
        for link in sys_net.iterdir():
            if any(product in _read(link / "device" / ".." / "product") for product in INTERNAL_PRODUCTS):
                names.add(link.name)
                macs.add(_read(link / "address").upper())
    return names, macs


def band(freq_mhz: int) -> str:
    """The band an access point's frequency is in."""
    if not freq_mhz:
        return ""
    return "2.4 GHz" if freq_mhz < BAND_24_LIMIT else "5 GHz" if freq_mhz < BAND_5_LIMIT else "6 GHz"


def ssid(point: NMAccessPoint) -> str:
    """An access point's (or wireless setting's) network name."""
    raw = point.get_ssid()
    return NM.utils_ssid_to_utf8(raw.get_data()) if raw else ""


def security(point: NMAccessPoint) -> str:
    """networkmanager-dmenu's security text: "WPA2", "WPA1 WPA2", "WPA3", "802.1X", "WEP", or "--" for open."""
    flags, wpa, rsn = point.get_flags(), point.get_wpa_flags(), point.get_rsn_flags()
    sec = getattr(NM, "80211ApSecurityFlags")
    text = ""
    if (flags & getattr(NM, "80211ApFlags").PRIVACY) and wpa == 0 and rsn == 0:
        text = " WEP"
    if wpa:
        text = " WPA1"
    if rsn & sec.KEY_MGMT_PSK:
        text += " WPA2"
    if rsn & sec.KEY_MGMT_SAE:
        text += " WPA3"
    if (wpa & sec.KEY_MGMT_802_1X) or (rsn & sec.KEY_MGMT_802_1X):
        text += " 802.1X"
    if (wpa & sec.KEY_MGMT_OWE) or (rsn & sec.KEY_MGMT_OWE):
        text += " OWE"
    return text.lstrip() or "--"


def unique_names(connections: Sequence[NMConnection]) -> list[str]:
    """A name per profile, unique in the list (duplicates say when they were last used, then their UUID start)."""
    ids = Counter(c.get_id() for c in connections)
    quals: list[list[str]] = []
    for connection in connections:
        if ids[connection.get_id()] == 1:
            quals.append([])
            continue
        setting = connection.get_setting_connection()
        stamp = setting.get_timestamp() if setting is not None else 0
        quals.append([f"last used {strftime('%Y-%m-%d', localtime(stamp))}"] if stamp else ["never used"])
    dups = Counter((c.get_id(), tuple(q)) for c, q in zip(connections, quals, strict=True))
    for connection, qual in zip(connections, quals, strict=True):
        if qual and dups[(connection.get_id(), tuple(qual))] > 1:
            qual.append(connection.get_uuid()[:8])
    return [f"{c.get_id()} ({', '.join(q)})" if q else c.get_id() for c, q in zip(connections, quals, strict=True)]


def matches_adapter(connection: NMConnection, adapter: NMDevice) -> bool:
    """Whether a Wi-Fi profile is for ``adapter`` (its MAC, its interface name, or any adapter)."""
    mac = connection.get_setting_wireless().get_mac_address()
    if mac is not None:
        return bool(mac == adapter.get_permanent_hw_address())
    interface = connection.get_setting_connection().get_interface_name()
    if interface is not None:
        return bool(interface == adapter.get_iface())
    return True


@dataclass(frozen=True)
class Networks:
    """The access points to list for an adapter, the one in use and its active connection."""

    points: list[NMAccessPoint]
    active: NMAccessPoint | None
    active_connection: NMActiveConnection | None


def access_points(
    adapter: NMDevice, active: Sequence[NMActiveConnection], connections: Sequence[NMConnection]
) -> Networks:
    """networkmanager-dmenu's list: strongest first, one per network name, the active one kept, hotspots left out."""
    points: list[NMAccessPoint] = []
    names: list[str] = []
    active_point = adapter.get_active_access_point()
    every = sorted(adapter.get_access_points(), key=lambda p: p.get_strength(), reverse=True)
    if adapter.get_mode() == getattr(NM, "80211Mode").AP:  # the adapter is a hotspot: it is not in the list
        if active_point in every:
            every.remove(active_point)
        active_point = None
    current = [
        c
        for c in connections
        if c.get_setting_wireless() is not None
        and c.get_setting_wireless().get_mode() != "ap"
        and matches_adapter(c, adapter)
    ]
    active_connection = None
    active_name = None
    if active_point is not None:
        matching = [c for c in current if active_point.connection_valid(c)]
        found = [a for a in active if a.get_connection() in matching]
        active_connection = found[0] if found else None
        active_name = ssid(active_point)
    for point in every:
        name = ssid(point)
        if point is not active_point and name == active_name:
            continue  # the same network as the one in use, through another access point
        if name not in names:
            names.append(name)
            points.append(point)
    return Networks(points, active_point, active_connection)


def is_hotspot(connection: NMConnection) -> bool:
    """Whether a profile is a hotspot this machine offers."""
    wireless = connection.get_setting_wireless()
    return wireless is not None and wireless.get_mode() == "ap"


def wifi_adapter(client: NMClient) -> NMDevice | None:
    """The (first) Wi-Fi adapter."""
    return next((d for d in client.get_devices() if isinstance(d, NM.DeviceWifi)), None)


@dataclass
class Other:
    """An action row: its sort order, label and action."""

    order: float
    label: str
    action: Action


@dataclass(frozen=True)
class Desktop:
    """What the flyout reaches outside NetworkManager: pages, programs (started or looked for), the machine's links."""

    open_target: Callable[[str], object] = launching.open_target
    spawn: Callable[[list[str]], object] = launching.spawn
    internal: tuple[set[str], set[str]] = field(default_factory=internal_links)
    installed: Callable[[str], bool] = lambda name: shutil.which(name) is not None


class NetworkFlyout:
    """The Wi-Fi and VPN flyout, following NetworkManager while it is open."""

    def __init__(self, client: NMClient, anchor: Anchor | None, notify: Notify, desktop: Desktop | None = None) -> None:
        """The flyout for ``client``'s connections, hanging from ``anchor``."""
        self.client, self.anchor, self.notify = client, anchor, notify
        self.desktop = desktop if desktop is not None else Desktop()
        self.menu = Menu(NAME, anchor, MenuSpec(TITLE, PLACEHOLDER, COLUMNS, self.build()))
        self.menu.flyout.on_close = self._closed
        self.follow_up: Menu | None = None
        self._again: NetworkFlyout | None = None
        self._rescan_timer: int | None = None
        self._rescan_cancelled = False
        self._handlers: list[tuple[NMClient | NMDevice, int]] = []

    def menus(self) -> list[Menu]:
        """Every menu this flyout (and any reopened rescan chain) owns."""
        menus = [self.menu]
        if self._again is not None:
            menus.extend(self._again.menus())
        elif self.follow_up is not None:
            menus.append(self.follow_up)
        return menus

    def close(self) -> None:
        """Close this flyout, any follow-up or reopened rescan chain, and cancel any pending rescan reopen."""
        self._rescan_cancelled = True
        if self._rescan_timer is not None:
            GLib.source_remove(self._rescan_timer)
            self._rescan_timer = None
        self.menu.close()
        if self.follow_up is not None:
            self.follow_up.close()
        if self._again is not None:
            self._again.close()

    # What it shows ----------------------------------------------------------------------------------------------

    def _connections(self) -> list[NMConnection]:
        return list(self.client.get_connections())

    def _is_internal(self, connection: NMConnection) -> bool:
        names, macs = self.desktop.internal
        wired = connection.get_setting_wired()
        mac = (wired.get_mac_address() or "").upper() if wired else ""
        return connection.get_interface_name() in names or mac in macs

    def build(self) -> list[Section]:
        """The flyout's sections as NetworkManager is now."""
        connections = self._connections()
        active = list(self.client.get_active_connections())
        active_uuids = {a.get_uuid() for a in active}
        sections = [self._networks(connections, active)]
        vpn = Section("VPN", VPN_HEADERS)
        vpns = [c for c in connections if c.is_type(NM.SETTING_VPN_SETTING_NAME)]
        wireguards = [c for c in connections if c.is_type(NM.SETTING_WIREGUARD_SETTING_NAME)]
        for kind, group in (("VPN", vpns), ("WireGuard", wireguards)):
            for connection, name in zip(group, unique_names(group), strict=True):
                on = connection.get_uuid() in active_uuids
                detail = ""
                setting = connection.get_setting_vpn()
                if setting is not None:
                    service = (setting.get_service_type() or "").rsplit(".", 1)[-1]
                    detail = VPN_TYPES.get(service, service)
                cells = {
                    "type": kind,
                    "name": name,
                    "detail": detail or "WireGuard",
                    "band": "",
                    "signal": "Connected" if on else "",
                }
                vpn.items.append(Item(cells, self._toggle_profile(connection, active), on))
        others = self._others(connections, active)
        if not vpn.items:
            vpn.headers = None
            settings = next((o.action for o in others if o.label.startswith("Network settings")), None)
            vpn.items.append(Item({"label": "No VPN profiles yet: add or import one…"}, settings))
        sections.append(vpn)
        wired_profiles = [
            c for c in connections if c.is_type(NM.SETTING_WIRED_SETTING_NAME) and not self._is_internal(c)
        ]
        if wired_profiles:
            wired = Section("WIRED", WIRED_HEADERS)
            for connection, name in zip(wired_profiles, unique_names(wired_profiles), strict=True):
                on = connection.get_uuid() in active_uuids
                cells = {
                    "type": "Ethernet",
                    "name": name,
                    "detail": "",
                    "band": "",
                    "signal": "Connected" if on else "",
                }
                wired.items.append(Item(cells, self._toggle_profile(connection, active), on))
            sections.append(wired)
        sections.append(Section("ACTIONS", items=[Item({"label": o.label}, o.action) for o in others]))
        return sections

    def _networks(self, connections: list[NMConnection], active: list[NMActiveConnection]) -> Section:
        section = Section("WI-FI NETWORKS", NETWORK_HEADERS)
        adapter = wifi_adapter(self.client)
        rows = []
        if adapter is not None:
            found = access_points(adapter, active, connections)
            bssid = found.active.get_bssid() if found.active is not None else ""
            for point in found.points:
                on = point.get_bssid() == bssid
                rows.append((on, point, ssid(point), security(point), point.get_frequency(), point.get_strength()))
            for on, point, name, sec, freq, strength in sorted(rows, key=lambda r: (not r[0], -r[5])):
                cells = {
                    "type": "Wi-Fi",
                    "name": name or "(hidden network)",
                    "detail": "Open" if sec == "--" else sec,
                    "band": band(freq),
                    "signal": f"{strength}%",
                }
                action = self._deactivate(found.active_connection) if on else self._join(point, adapter, connections)
                section.items.append(Item(cells, action, on, {"signal": strength}, key=name))
        if not rows:
            section.headers = None
            section.items.append(Item({"label": "No networks found (Wi-Fi off or out of range)"}))
        return section

    def _others(self, connections: list[NMConnection], active: list[NMActiveConnection]) -> list[Other]:
        """The ACTIONS rows, in wifi-menu's order.

        networkmanager-dmenu's own actions under wifi-menu's labels, then the profiles that have no heading here
        (Bluetooth, VLAN, hotspot, mobile broadband) as networkmanager-dmenu labelled them.
        """
        wifi_on = bool(self.client.wireless_get_enabled())
        networking_on = bool(self.client.networking_get_enabled())
        modems = self.desktop.installed("ModemManager")
        others = [
            Other(OTHER_PROFILES, label, action)
            for label, action in self._unheaded_profiles(connections, active, modems=modems)
        ]
        others.append(
            Other(6, "Turn Wi-Fi off", lambda: self.set_wifi(on=False))
            if wifi_on
            else Other(0, "Turn Wi-Fi on", lambda: self.set_wifi(on=True))
        )
        if not networking_on:  # turning networking off would cut every connection, VPN included: not offered
            others.append(Other(0, "Turn networking on", self.networking_on))
        others.append(Other(4, "Network settings: edit, add or import VPN…", self.editor))
        others.append(Other(5, "Forget a saved connection…", self.forget))
        if wifi_on:
            others.append(Other(1, "Rescan Wi-Fi networks", self.rescan))
            others.append(Other(2, "Show current Wi-Fi password", self.show_password))
        others.append(Other(3, "Saved connections…", lambda: self.saved(connections, modems=modems)))
        no_internet = self.client.get_connectivity() in {NM.ConnectivityState.PORTAL, NM.ConnectivityState.LIMITED}
        # NeoDesk's own captive-portal handling (it replaced captive-portal-helper, which wifi-menu still started)
        others.append(
            Other(
                PORTAL_FIRST if no_internet else PORTAL_LATER,
                "Open Wi-Fi login page (hotel, airport, café)",
                lambda: self.desktop.open_target(PORTAL_PAGE),
            )
        )
        return sorted(others, key=lambda o: o.order)

    def _unheaded_profiles(
        self, connections: list[NMConnection], active: list[NMActiveConnection], *, modems: bool
    ) -> list[tuple[str, Action]]:
        """Rows for profiles with no heading of their own, as networkmanager-dmenu named them ("name:LABEL")."""
        groups: list[tuple[str, list[NMConnection]]] = [
            ("VLAN", [c for c in connections if c.is_type(NM.SETTING_VLAN_SETTING_NAME)])
        ]
        if modems:
            groups.append(("GSM", [c for c in connections if c.is_type(NM.SETTING_GSM_SETTING_NAME)]))
        groups.append(("Bluetooth", [c for c in connections if c.is_type(NM.SETTING_BLUETOOTH_SETTING_NAME)]))
        rows: list[tuple[str, Action]] = []
        for label, group in groups:
            rows += [
                (f"{name}:{label}", self._toggle_profile(c, active))
                for c, name in zip(group, unique_names(group), strict=True)
            ]
        if modems:
            on = bool(self.client.wwan_get_enabled())
            rows.append((f"{'Disable' if on else 'Enable'} WWAN", lambda: self.set_wwan(on=not on)))
        hotspots = [c for c in connections if is_hotspot(c)]
        for connection, name in zip(hotspots, unique_names(hotspots), strict=True):
            rows.append(
                (
                    f"{name} '{ssid(connection.get_setting_wireless())}':Hotspot",
                    self._toggle_profile(connection, active),
                )
            )
        return rows

    # Opening and closing ----------------------------------------------------------------------------------------

    def open(self) -> None:
        """Show it, and follow NetworkManager (networks found or lost, connections coming and going)."""
        for signal in (
            "notify::active-connections",
            "connection-added",
            "connection-removed",
            "notify::wireless-enabled",
            "notify::networking-enabled",
            "notify::connectivity",
        ):
            self._handlers.append((self.client, self.client.connect(signal, self._changed)))
        adapter = wifi_adapter(self.client)
        if adapter is not None:
            for signal in ("access-point-added", "access-point-removed", "notify::active-access-point"):
                self._handlers.append((adapter, adapter.connect(signal, self._changed)))
        self.menu.open()

    def _changed(self, *_args: object) -> None:
        self.menu.update(self.build())

    def _closed(self, action: Action | None) -> None:
        for source, handler in self._handlers:
            source.handler_disconnect(handler)
        self._handlers.clear()
        if action is not None:
            action()

    # Actions ----------------------------------------------------------------------------------------------------

    def _say(self, summary: str, body: str | None = None, *, critical: bool = False) -> None:
        self.notify(summary, body or "", Urgency.CRITICAL if critical else Urgency.LOW, NOTIFY_TIMEOUT_MS)

    def _deactivate(self, active: NMActiveConnection | None) -> Action:
        def run() -> None:
            if active is None:
                return
            name = active.get_id()

            def done(client: NMClient, result: Gio.AsyncResult) -> None:
                try:
                    ok = client.deactivate_connection_finish(result)
                except GLib.Error as error:
                    self._say(f"Problem deactivating {name}: {error.message}", critical=True)
                    return
                self._say(f"Deactivated {name}" if ok else f"Problem deactivating {name}", critical=not ok)

            self.client.deactivate_connection_async(active, None, done)

        return run

    def _toggle_profile(self, connection: NMConnection, active: list[NMActiveConnection]) -> Action:
        running = next((a for a in active if a.get_uuid() == connection.get_uuid()), None)
        if running is not None:
            return self._deactivate(running)
        return lambda: self._activate(connection, None, None, connection.get_id())

    def _activate(self, connection: NMConnection, adapter: NMDevice | None, point: str | None, name: str) -> None:
        def done(client: NMClient, result: Gio.AsyncResult) -> None:
            try:
                started = client.activate_connection_finish(result)
            except GLib.Error as error:
                self._say(f"Problem activating {name}: {error.message}", critical=True)
                return
            if started is None:
                self._say(f"Problem activating {name}", critical=True)
                return
            self._say(f"Connecting to {started.get_id()}")
            self._watch_activation(started, adapter)

        self.client.activate_connection_async(connection, adapter, point, None, done)

    def _watch_activation(self, started: NMActiveConnection, adapter: NMDevice | None) -> None:
        """Say so when the device has not finished activating after ACTIVATION_WAIT_S, as networkmanager-dmenu did."""
        devices = [adapter] if adapter is not None else list(started.get_devices())
        if not devices:
            return
        device = devices[0]
        if device.get_state() == NM.DeviceState.ACTIVATED:
            return

        def state_changed(_device: NMDevice, new: int, _old: int, _reason: int) -> None:
            if new == NM.DeviceState.ACTIVATED:
                GLib.source_remove(timer)
                device.handler_disconnect(handler)  # NM.Device's own disconnect() takes the device off the network

        def gave_up() -> bool:
            device.handler_disconnect(handler)
            self._say(
                f"{device.get_iface()} did not finish activating",
                f"Gave up waiting after {ACTIVATION_WAIT_S} seconds",
                critical=True,
            )
            return False

        timer = GLib.timeout_add_seconds(ACTIVATION_WAIT_S, gave_up)
        handler = device.connect("state-changed", state_changed)

    def _join(self, point: NMAccessPoint, adapter: NMDevice, connections: list[NMConnection]) -> Action:
        def run() -> None:
            saved = [
                c
                for c in connections
                if c.get_setting_wireless() is not None and matches_adapter(c, adapter) and point.connection_valid(c)
            ]
            path = point.get_path()
            if len(saved) == 1:
                self._activate(saved[0], adapter, path, saved[0].get_id())
            elif saved:  # the network was saved twice: ask which profile, as networkmanager-dmenu did
                self._choose(
                    "Choose a connection",
                    "CHOOSE CONNECTION",
                    saved,
                    lambda c: self._activate(c, adapter, path, c.get_id()),
                )
            else:
                self._new_network(point, adapter)

        return run

    def _new_network(self, point: NMAccessPoint, adapter: NMDevice) -> None:
        sec = security(point)
        if "802.1X" in sec:
            self._say("802.1X networks are not supported", "Add the connection with the editor first", critical=True)
            return
        profile = new_profile(point, adapter, sec)

        def done(client: NMClient, result: Gio.AsyncResult) -> None:
            try:
                started = client.add_and_activate_connection_finish(result)
                connection = started.get_connection()
            except (GLib.Error, AttributeError) as error:
                self._say(f"Connection to {ssid(point)} failed: {getattr(error, 'message', str(error))}", critical=True)
                return
            self._say(f"Connecting to {connection.get_id()}")
            self._watch_activation(started, adapter)

        # No password in the profile: NetworkManager asks NeoDesk's password agent for it, as for every secret.
        self.client.add_and_activate_connection_async(profile, adapter, point.get_path(), None, done)

    def _set_radio(self, prop: str, *, on: bool) -> None:
        self.client.dbus_set_property(
            NM.DBUS_PATH, NM.DBUS_INTERFACE, prop, GLib.Variant.new_boolean(on), -1, None, None, None
        )

    def set_wifi(self, *, on: bool) -> None:
        """Turn Wi-Fi on or off."""
        self._set_radio("WirelessEnabled", on=on)
        self._say(f"WiFi {'enabled' if on else 'disabled'}")

    def set_wwan(self, *, on: bool) -> None:
        """Turn mobile broadband on or off."""
        self._set_radio("WwanEnabled", on=on)
        self._say(f"Wwan {'enabled' if on else 'disabled'}")

    def networking_on(self) -> None:
        """Turn networking on."""
        self.client.dbus_call(
            NM.DBUS_PATH, NM.DBUS_INTERFACE, "Enable", GLib.Variant("(b)", (True,)), None, -1, None, None, None
        )
        self._say("Networking enabled")

    def editor(self) -> None:
        """Open NetworkManager's connection editor (or nmtui in a terminal when it is not installed)."""
        if self.desktop.installed(EDITOR):
            self.desktop.spawn([EDITOR])
        elif self.desktop.installed("nmtui"):
            self.desktop.spawn([TERMINAL, "-e", "nmtui"])
        else:
            self._say("No network connection editor installed", critical=True)

    def show_password(self) -> None:
        """Show the current Wi-Fi password in a terminal."""
        self.desktop.spawn(shlex.split(REVEAL_KEY_COMMAND))

    def rescan(self) -> None:
        """Ask the adapter to scan, and show the flyout again once the scan has had time to finish."""
        adapter = wifi_adapter(self.client)
        if adapter is None:
            return

        def done(device: NMDevice, result: Gio.AsyncResult) -> None:
            try:
                ok = device.request_scan_finish(result)
            except GLib.Error as error:
                self._say(f"WiFi scan failed: {error.message}", critical=True)
            else:
                self._say("WiFi scan running..." if ok else "WiFi scan failed", critical=not ok)
            if self._rescan_cancelled:
                return
            # networkmanager-dmenu showed the networks again after the delay whatever the answer
            if self._rescan_timer is not None:
                GLib.source_remove(self._rescan_timer)
            self._rescan_timer = GLib.timeout_add_seconds(RESCAN_DELAY_S, finished)

        def finished() -> bool:
            self._rescan_timer = None
            if self._rescan_cancelled:
                return False
            self._say("WiFi scan complete")
            again = NetworkFlyout(self.client, self.anchor, self.notify, self.desktop)
            self._again = again
            self.follow_up = again.menu
            again.open()
            return False

        adapter.request_scan_async(None, done)

    def _choose(
        self, title: str, heading: str, connections: list[NMConnection], then: Callable[[NMConnection], object]
    ) -> None:
        names = unique_names(connections)
        items = [Item({"label": name}, _bind(then, c)) for c, name in zip(connections, names, strict=True)]
        self.follow_up = Menu(NAME, self.anchor, MenuSpec(title, "", COLUMNS, [Section(heading, items=items)]))
        self.follow_up.open()

    def saved(self, connections: list[NMConnection], *, modems: bool) -> None:
        """The profiles listed under no heading (Wi-Fi networks, bridges); choosing one activates it, as before."""
        listed = [
            NM.SETTING_VPN_SETTING_NAME,
            NM.SETTING_WIREGUARD_SETTING_NAME,
            NM.SETTING_WIRED_SETTING_NAME,
            NM.SETTING_BLUETOOTH_SETTING_NAME,
            NM.SETTING_VLAN_SETTING_NAME,
        ]
        if modems:  # mobile broadband profiles have their own rows only while ModemManager is installed
            listed.append(NM.SETTING_GSM_SETTING_NAME)
        saved = [c for c in connections if not any(c.is_type(t) for t in listed) and not is_hotspot(c)]
        # networkmanager-dmenu listed these as never active, so choosing one always activates it
        self._choose(
            "Saved connections", "SAVED CONNECTIONS", saved, lambda c: self._activate(c, None, None, c.get_id())
        )

    def forget(self) -> None:
        """Choose a saved profile, confirm, and delete it (never the machine's internal links: see WIRED)."""
        forgettable = [c for c in self._connections() if not self._is_internal(c)]
        self._choose("Forget a saved connection", "CHOOSE CONNECTION TO DELETE", forgettable, self._confirm_delete)

    def _confirm_delete(self, connection: NMConnection) -> None:
        name = unique_names([connection])[0]
        items = [
            Item({"label": "No"}, lambda: None, key="no"),
            Item({"label": "Yes"}, lambda: self._delete(connection), key="yes"),
        ]
        self.follow_up = Menu(
            NAME,
            self.anchor,
            MenuSpec(f"Delete '{name}'?", "", COLUMNS, [Section(f"DELETE '{name.upper()}'?", items=items)]),
        )
        self.follow_up.open()

    def _delete(self, connection: NMConnection) -> None:
        name = connection.get_id()

        def done(remote: NMConnection, result: Gio.AsyncResult) -> None:
            try:
                ok = remote.delete_finish(result)
            except GLib.Error as error:
                self._say(f"Problem deleting {name}: {error.message}", critical=True)
                return
            self._say(f"Deleted {name}" if ok else f"Problem deleting {name}", critical=not ok)

        connection.delete_async(None, done)


def _bind(then: Callable[[NMConnection], object], connection: NMConnection) -> Action:
    return lambda: then(connection)


def new_profile(point: NMAccessPoint, adapter: NMDevice, sec: str) -> NMConnection:
    """A profile for a network not saved before.

    networkmanager-dmenu's create_wifi_profile without the password: NetworkManager asks the password agent for it.
    """
    profile = NM.SimpleConnection.new()
    setting = NM.SettingConnection.new()
    setting.set_property(NM.SETTING_CONNECTION_ID, ssid(point))
    setting.set_property(NM.SETTING_CONNECTION_UUID, str(uuid.uuid4()))
    setting.set_property(NM.SETTING_CONNECTION_TYPE, "802-11-wireless")
    profile.add_setting(setting)
    wireless = NM.SettingWireless.new()
    wireless.set_property(NM.SETTING_WIRELESS_SSID, point.get_ssid())
    wireless.set_property(NM.SETTING_WIRELESS_MODE, "infrastructure")
    wireless.set_property(NM.SETTING_WIRELESS_MAC_ADDRESS, adapter.get_permanent_hw_address())
    profile.add_setting(wireless)
    for config in (NM.SettingIP4Config.new(), NM.SettingIP6Config.new()):
        config.set_property(NM.SETTING_IP_CONFIG_METHOD, "auto")
        profile.add_setting(config)
    if sec != "--":
        secured = NM.SettingWirelessSecurity.new()
        if "WPA" in sec:
            secured.set_property(NM.SETTING_WIRELESS_SECURITY_KEY_MGMT, "sae" if "WPA3" in sec else "wpa-psk")
            secured.set_property(NM.SETTING_WIRELESS_SECURITY_AUTH_ALG, "open")
        elif "WEP" in sec:
            secured.set_property(NM.SETTING_WIRELESS_SECURITY_KEY_MGMT, "None")
            secured.set_property(NM.SETTING_WIRELESS_SECURITY_WEP_KEY_TYPE, NM.WepKeyType.PASSPHRASE)
        profile.add_setting(secured)
    return profile
