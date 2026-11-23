"""NetworkManager through libnm: Wi-Fi, wired, VPN and the per-connection settings Settings shows.

Reads are synchronous (libnm keeps a cached copy of NetworkManager's state). Changes are asynchronous in
NetworkManager; their outcome is reported through ``on_done`` with a sentence for the user. Validation happens
before anything is sent, so a bad address never reaches NetworkManager.
"""

import importlib
import ipaddress
import shutil
import socket
import subprocess
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import gi

gi.require_version("NM", "1.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk import config  # noqa: E402
from neodesk.settings.controls import SettingError  # noqa: E402

# libnm has no type stubs: this module is the typed boundary around it. NM objects are opaque here.
NM: Any = importlib.import_module("gi.repository.NM")
type NMClient = Any
type NMConnection = Any
type NMDevice = Any
type NMAccessPoint = Any
type NMActiveConnection = Any
type NMSetting = Any

type Done = Callable[[str], None]

VPN_TYPES = frozenset({NM.SETTING_VPN_SETTING_NAME, NM.SETTING_WIREGUARD_SETTING_NAME})
IMPORT_TYPES = {".ovpn": "openvpn", ".conf": "wireguard"}
IMPORT_TIMEOUT_S = 30
MAC_POLICIES = ("permanent", "stable", "random")
IP_METHODS = ("auto", "manual", "disabled")
METERED = {"unknown": NM.Metered.UNKNOWN, "yes": NM.Metered.YES, "no": NM.Metered.NO}
AP_PRIVACY = getattr(NM, "80211ApFlags").PRIVACY  # the GI name starts with a digit
PORTAL_PAGE = "http://neverssl.com/"
MAX_SSID_BYTES = 32
IPV4, IPV6 = 4, 6
MIN_PSK, MAX_PSK = 8, 63


@dataclass(frozen=True)
class WifiNetwork:
    """A network in range (the strongest access point of an SSID)."""

    ssid: str
    strength: int
    secured: bool
    active: bool
    saved: bool


@dataclass(frozen=True)
class ManualIp:
    """Fixed addressing: ``address`` with its prefix (192.168.1.20/24), a gateway, DNS servers."""

    address: str
    gateway: str = ""
    dns: str = ""


@dataclass(frozen=True)
class IpConfig:
    """How a connection gets its address: ``method`` and, for "manual", the fixed addressing."""

    method: str
    manual: ManualIp | None = None


@dataclass(frozen=True)
class Details:
    """The per-connection settings Settings shows."""

    autoconnect: bool
    metered: str  # a METERED key
    mac_policy: str  # a MAC_POLICIES entry, or "" for NetworkManager's default
    proxy: str  # the PAC URL, "" for none
    ip4: IpConfig
    ip6: IpConfig


@dataclass(frozen=True)
class Profile:
    """A saved connection."""

    uuid: str
    name: str
    kind: str  # 802-11-wireless, 802-3-ethernet, vpn, wireguard …
    active: bool


def _ssid(ap: NMDevice) -> str:
    data = ap.get_ssid()
    return NM.utils_ssid_to_utf8(data.get_data()) if data is not None else ""


def is_wifi(device: NMDevice) -> bool:
    """Whether ``device`` is a Wi-Fi adapter."""
    return isinstance(device, NM.DeviceWifi)


def _settings_ssid(connection: NMConnection) -> str:
    wifi = connection.get_setting_wireless()
    data = wifi.get_ssid() if wifi is not None else None
    return NM.utils_ssid_to_utf8(data.get_data()) if data is not None else ""


class Network:
    """NetworkManager for Settings."""

    def __init__(self, home: Path, client: NMClient | None = None, on_done: Done = lambda _m: None) -> None:
        """Use ``client`` or connect to NetworkManager; ``~`` in typed paths means ``home``."""
        self.home = home
        self.client = client or NM.Client.new(None)
        self.on_done = on_done

    # Reading -------------------------------------------------------------------------------------------------

    def wifi_devices(self) -> list[NMDevice]:
        """Wi-Fi adapters."""
        return [d for d in self.client.get_devices() if is_wifi(d)]

    def wifi_enabled(self) -> bool:
        """Whether Wi-Fi is switched on."""
        return bool(self.client.wireless_get_enabled())

    def networks(self) -> list[WifiNetwork]:
        """Networks in range, strongest first, the connected one at the top."""
        saved = {_settings_ssid(c) for c in self.client.get_connections() if c.get_setting_wireless() is not None}
        best: dict[str, WifiNetwork] = {}
        for device in self.wifi_devices():
            active = device.get_active_access_point()
            for ap in device.get_access_points():
                ssid = _ssid(ap)
                if not ssid:
                    continue
                secured = bool(ap.get_wpa_flags() or ap.get_rsn_flags() or ap.get_flags() & AP_PRIVACY)
                network = WifiNetwork(ssid, ap.get_strength(), secured, ap == active, ssid in saved)
                if ssid not in best or (network.active, network.strength) > (best[ssid].active, best[ssid].strength):
                    best[ssid] = network
        return sorted(best.values(), key=lambda n: (not n.active, -n.strength, n.ssid.lower()))

    def profiles(self, kinds: Sequence[str] | None = None) -> list[Profile]:
        """Saved connections (of ``kinds``), by name."""
        active = {a.get_uuid() for a in self.client.get_active_connections()}
        found = [
            Profile(c.get_uuid(), c.get_id(), c.get_connection_type(), c.get_uuid() in active)
            for c in self.client.get_connections()
            if kinds is None or c.get_connection_type() in kinds
        ]
        return sorted(found, key=lambda p: p.name.lower())

    def vpns(self) -> list[Profile]:
        """VPN and WireGuard connections."""
        return self.profiles(tuple(VPN_TYPES))

    def wired(self) -> list[tuple[str, str]]:
        """(interface, state) of each wired adapter."""
        return [(d.get_iface(), _state_text(d)) for d in self.client.get_devices() if isinstance(d, NM.DeviceEthernet)]

    def portal(self) -> bool:
        """Whether NetworkManager detected a login page (captive portal)."""
        return bool(self.client.get_connectivity() == NM.ConnectivityState.PORTAL)

    def connection(self, uuid: str) -> NMConnection:
        """A saved connection by uuid."""
        found = self.client.get_connection_by_uuid(uuid)
        if found is None:
            msg = "that connection no longer exists"
            raise SettingError(msg)
        return found

    # Changing -------------------------------------------------------------------------------------------------

    def set_wifi_enabled(self, enabled: bool) -> None:  # noqa: FBT001 - a switch
        """Switch Wi-Fi on or off (NetworkManager asks polkit; desktop users are allowed by default)."""
        self._set_property("WirelessEnabled", GLib.Variant("b", enabled))

    def _set_property(self, name: str, value: GLib.Variant) -> None:
        try:
            self.client.get_dbus_connection().call_sync(
                NM.DBUS_SERVICE,
                NM.DBUS_PATH,
                "org.freedesktop.DBus.Properties",
                "Set",
                GLib.Variant("(ssv)", (NM.DBUS_INTERFACE, name, value)),
                None,
                Gio.DBusCallFlags.NONE,
                -1,
                None,
            )
        except GLib.Error as err:
            msg = f"NetworkManager refused: {err.message}"
            raise SettingError(msg) from err

    def _finish(self, what: str) -> Callable[[object, Gio.AsyncResult, object], None]:
        def done(source: object, result: Gio.AsyncResult, _data: object) -> None:
            try:
                finish = getattr(source, _FINISHERS[what])
                finish(result)
            except GLib.Error as err:
                self.on_done(f"{what.capitalize()} failed: {err.message}")
            else:
                self.on_done(_DONE[what])

        return done

    def connect_wifi(self, ssid: str, password: str = "", *, hidden: bool = False) -> str:  # nosec B107 - '' means none given
        """Join ``ssid`` (using its saved settings, or ``password`` for a new network)."""
        _check_ssid(ssid)
        devices = self.wifi_devices()
        if not devices:
            msg = "there is no Wi-Fi adapter"
            raise SettingError(msg)
        saved = next((c for c in self.client.get_connections() if _settings_ssid(c) == ssid), None)
        access_point = self._strongest(devices[0], ssid)
        if saved is not None and not password:
            self.client.activate_connection_async(saved, devices[0], access_point, None, self._finish("connect"), None)
            return f"Connecting to {ssid}…"
        if password and not MIN_PSK <= len(password) <= MAX_PSK:
            msg = f"a Wi-Fi password has {MIN_PSK} to {MAX_PSK} characters"
            raise SettingError(msg)
        connection = NM.SimpleConnection.new()
        wifi = NM.SettingWireless.new()
        wifi.set_property(NM.SETTING_WIRELESS_SSID, GLib.Bytes.new(ssid.encode()))
        wifi.set_property(NM.SETTING_WIRELESS_HIDDEN, hidden)
        connection.add_setting(wifi)
        if password:
            security = NM.SettingWirelessSecurity.new()
            security.set_property(NM.SETTING_WIRELESS_SECURITY_KEY_MGMT, "wpa-psk")
            security.set_property(NM.SETTING_WIRELESS_SECURITY_PSK, password)
            connection.add_setting(security)
        device = devices[0]

        def add() -> None:
            self.client.add_and_activate_connection_async(
                connection, device, access_point, None, self._finish("connect"), None
            )

        if saved is None:
            add()
            return f"Connecting to {ssid}…"

        def replaced(source: NMConnection, result: Gio.AsyncResult, _data: object) -> None:
            try:
                source.delete_finish(result)
            except GLib.Error as err:  # keep the saved network rather than add a second one
                self.on_done(f"Could not replace the saved {ssid}: {err.message}")
                return
            add()

        saved.delete_async(None, replaced, None)  # a new password for a saved network replaces it
        return f"Connecting to {ssid}…"

    @staticmethod
    def _strongest(device: NMDevice, ssid: str) -> str | None:
        """Object path of the strongest access point of ``ssid`` (None: not in range, e.g. a hidden network)."""
        points = [ap for ap in device.get_access_points() if _ssid(ap) == ssid]
        return max(points, key=lambda ap: ap.get_strength()).get_path() if points else None

    def forget(self, ssid: str) -> str:
        """Delete every saved connection for ``ssid``."""
        matching = [c for c in self.client.get_connections() if _settings_ssid(c) == ssid]
        if not matching:
            msg = f"{ssid} is not saved"
            raise SettingError(msg)
        for connection in matching:
            connection.delete_async(None, self._finish("forget"), None)
        return f"Forgetting {ssid}…"

    def toggle(self, uuid: str) -> str:
        """Connect a saved connection, or disconnect it if it is active."""
        connection = self.connection(uuid)
        active = next((a for a in self.client.get_active_connections() if a.get_uuid() == uuid), None)
        if active is not None:
            self.client.deactivate_connection_async(active, None, self._finish("disconnect"), None)
            return f"Disconnecting {connection.get_id()}…"
        self.client.activate_connection_async(connection, None, None, None, self._finish("connect"), None)
        return f"Connecting {connection.get_id()}…"

    def import_vpn(self, path_text: str) -> str:
        """Import an OpenVPN (.ovpn) or WireGuard (.conf) file with nmcli."""
        try:
            path = config.expand_home(path_text.strip(), self.home)
        except config.ConfigError as err:
            raise SettingError(str(err)) from err
        kind = IMPORT_TYPES.get(path.suffix.lower())
        if kind is None or not path.is_file():
            msg = "choose an existing .ovpn (OpenVPN) or .conf (WireGuard) file"
            raise SettingError(msg)
        nmcli = shutil.which("nmcli")
        if nmcli is None:
            msg = "nmcli is not installed"
            raise SettingError(msg)
        try:
            proc = subprocess.run(  # noqa: S603 - fixed program; the path is one argument
                [nmcli, "connection", "import", "type", kind, "file", str(path)],
                capture_output=True,
                text=True,
                timeout=IMPORT_TIMEOUT_S,
                check=False,
            )
        except subprocess.TimeoutExpired as err:  # a hung nmcli used to escape as an exception
            msg = "the VPN was not imported: nmcli did not answer"
            raise SettingError(msg) from err
        if proc.returncode != 0:
            msg = f"the VPN was not imported: {proc.stderr.strip() or proc.stdout.strip()}"
            raise SettingError(msg)
        return f"Imported {path.stem}"

    # Per-connection settings ------------------------------------------------------------------------------------

    def edit(self, uuid: str, change: Callable[[NMConnection], None]) -> None:
        """Apply ``change`` to a copy of a saved connection; save it only if NetworkManager would accept it.

        The cached connection is never changed here: libnm refreshes it when NetworkManager reports the saved
        connection, so a refused or failed edit never lingers in what Settings shows. NetworkManager re-applies
        the saved settings when it reconnects.
        """
        connection = self.connection(uuid)
        edited = NM.SimpleConnection.new_clone(connection)
        change(edited)
        try:
            edited.verify()
        except GLib.Error as err:
            msg = f"NetworkManager would not accept that: {err.message}"
            raise SettingError(msg) from err
        settings = edited.to_dbus(NM.ConnectionSerializationFlags.ALL)
        connection.update2(settings, NM.SettingsUpdate2Flags.TO_DISK, None, None, self._finish("save"), None)

    def details(self, uuid: str) -> Details:
        """A saved connection's settings, as Settings shows them (nothing is changed)."""
        connection = self.connection(uuid)
        base = connection.get_setting_connection()
        wifi = connection.get_setting_wireless()
        proxy = connection.get_setting_proxy()
        cloned = (wifi.get_cloned_mac_address() if wifi is not None else None) or ""
        metered = next((k for k, v in METERED.items() if v == base.get_metered()), "unknown")  # GUESS_* = automatic
        return Details(
            autoconnect=bool(base.get_autoconnect()),
            metered=metered,
            mac_policy=cloned if cloned in MAC_POLICIES else "",
            proxy=(proxy.get_pac_url() if proxy is not None else None) or "",
            ip4=_ip_config(connection, IPV4),
            ip6=_ip_config(connection, IPV6),
        )

    def set_ip(self, uuid: str, family: int, method: str, manual: ManualIp | None = None) -> None:
        """IP method (auto/manual/disabled) and, for manual, address/prefix, gateway and DNS servers."""
        if method not in IP_METHODS:
            msg = f"the address method must be one of {', '.join(IP_METHODS)}"
            raise SettingError(msg)
        fixed = _parse_manual(manual, family) if method == "manual" else None

        def change(connection: NMConnection) -> None:
            setting = _ip_setting(connection, family)
            setting.set_property(NM.SETTING_IP_CONFIG_METHOD, method)
            setting.clear_addresses()
            setting.clear_dns()
            setting.set_property(NM.SETTING_IP_CONFIG_GATEWAY, None)  # a gateway without an address is invalid
            if fixed is not None:
                interface, gateway, servers = fixed
                setting.add_address(
                    NM.IPAddress.new(family_constant(family), str(interface.ip), interface.network.prefixlen)
                )
                setting.set_property(NM.SETTING_IP_CONFIG_GATEWAY, str(gateway) if gateway else None)
                for server in servers:
                    setting.add_dns(server)

        self.edit(uuid, change)

    def set_autoconnect(self, uuid: str, enabled: bool) -> None:  # noqa: FBT001
        """Join automatically when in range."""
        self.edit(uuid, lambda c: c.get_setting_connection().set_property(NM.SETTING_CONNECTION_AUTOCONNECT, enabled))

    def set_metered(self, uuid: str, value: str) -> None:
        """Treat the connection as metered (apps should limit background data)."""
        if value not in METERED:
            msg = f"metered must be one of {', '.join(METERED)}"
            raise SettingError(msg)
        self.edit(
            uuid, lambda c: c.get_setting_connection().set_property(NM.SETTING_CONNECTION_METERED, METERED[value])
        )

    def set_mac_policy(self, uuid: str, policy: str) -> None:
        """Wi-Fi hardware address: the real one, a stable random one per network, or a new one each time.

        "" leaves it to NetworkManager's default.
        """
        if policy and policy not in MAC_POLICIES:
            msg = f"MAC address must be one of {', '.join(MAC_POLICIES)}"
            raise SettingError(msg)

        def change(connection: NMConnection) -> None:
            wifi = connection.get_setting_wireless()
            if wifi is None:
                msg = "only Wi-Fi connections have this setting"
                raise SettingError(msg)
            wifi.set_property(NM.SETTING_WIRELESS_CLONED_MAC_ADDRESS, policy or None)

        self.edit(uuid, change)

    def set_proxy(self, uuid: str, pac_url: str) -> None:
        """Use a proxy auto-configuration URL for this connection ('' for no proxy)."""
        url = pac_url.strip()
        if url and not url.startswith(("http://", "https://")):
            msg = "the proxy configuration address must start with http:// or https://"
            raise SettingError(msg)

        def change(connection: NMConnection) -> None:
            proxy = connection.get_setting_proxy()
            if proxy is None:
                proxy = NM.SettingProxy.new()
                connection.add_setting(proxy)
            proxy.set_property(
                NM.SETTING_PROXY_METHOD, NM.SettingProxyMethod.AUTO if url else NM.SettingProxyMethod.NONE
            )
            proxy.set_property(NM.SETTING_PROXY_PAC_URL, url or None)

        self.edit(uuid, change)


_FINISHERS = {
    "connect": "activate_connection_finish",
    "disconnect": "deactivate_connection_finish",
    "forget": "delete_finish",
    "save": "update2_finish",
}
_DONE = {"connect": "Connected", "disconnect": "Disconnected", "forget": "Forgotten", "save": "Saved"}


def _ip_setting(connection: NMConnection, family: int) -> NMSetting:
    """The connection's IPv4/IPv6 setting, added if missing (call it on an edited copy only)."""
    setting = connection.get_setting_ip4_config() if family == IPV4 else connection.get_setting_ip6_config()
    if setting is None:
        setting = NM.SettingIP4Config.new() if family == IPV4 else NM.SettingIP6Config.new()
        connection.add_setting(setting)
    return setting


def _ip_config(connection: NMConnection, family: int) -> IpConfig:
    setting = connection.get_setting_ip4_config() if family == IPV4 else connection.get_setting_ip6_config()
    if setting is None:
        return IpConfig("auto")
    method = setting.get_method() or "auto"
    if method != "manual" or setting.get_num_addresses() == 0:
        return IpConfig(method)
    address = setting.get_address(0)
    dns = " ".join(setting.get_dns(i) for i in range(setting.get_num_dns()))
    return IpConfig(
        method, ManualIp(f"{address.get_address()}/{address.get_prefix()}", setting.get_gateway() or "", dns)
    )


type Fixed = tuple[
    ipaddress.IPv4Interface | ipaddress.IPv6Interface, ipaddress.IPv4Address | ipaddress.IPv6Address | None, list[str]
]


def _parse_manual(manual: ManualIp | None, family: int) -> Fixed:
    """Validate fixed addressing before NetworkManager sees it."""
    if manual is None:
        msg = "a fixed address needs the address and prefix, e.g. 192.168.1.20/24"
        raise SettingError(msg)
    try:
        interface = ipaddress.ip_interface(manual.address.strip())
        gateway = ipaddress.ip_address(manual.gateway.strip()) if manual.gateway.strip() else None
        servers = [str(ipaddress.ip_address(s)) for s in manual.dns.replace(",", " ").split()]
    except ValueError as err:
        msg = f"not a valid address: {err}"
        raise SettingError(msg) from err
    wrong = [str(a) for a in (interface, gateway) if a is not None and a.version != family]
    wrong += [s for s in servers if ipaddress.ip_address(s).version != family]
    if wrong:
        msg = f"{', '.join(wrong)} is not an IPv{family} address"
        raise SettingError(msg)
    return interface, gateway, servers


def family_constant(family: int) -> int:
    """The socket family constant for IPv4 or IPv6."""
    return socket.AF_INET if family == IPV4 else socket.AF_INET6


def _check_ssid(ssid: str) -> None:
    if not ssid.strip() or len(ssid.encode()) > MAX_SSID_BYTES:
        msg = f"a network name has 1 to {MAX_SSID_BYTES} bytes"
        raise SettingError(msg)


def _state_text(device: NMDevice) -> str:
    state = device.get_state()
    if state == NM.DeviceState.ACTIVATED:
        return "Connected"
    if state == NM.DeviceState.UNAVAILABLE:
        return "Cable unplugged"
    return str(state.value_nick).replace("-", " ").capitalize()
