"""The Wi-Fi flyout's reading of NetworkManager: networkmanager-dmenu's wording, order and choices."""

from collections.abc import Callable
from collections.abc import Set as AbstractSet
from dataclasses import dataclass, field
from pathlib import Path

import pytest
from gi.repository import GLib

from neodesk.bar.flyouts import network
from neodesk.bar.notify import Urgency
from neodesk.settings.backends.network import NM

SEC = getattr(NM, "80211ApSecurityFlags")
WATCH_SETTLE_MS = 2500
PRIVACY = getattr(NM, "80211ApFlags").PRIVACY
INFRA, AP_MODE = getattr(NM, "80211Mode").INFRA, getattr(NM, "80211Mode").AP


@dataclass(eq=False)
class Point:
    """An access point as libnm hands it over (the parts the flyout reads)."""

    name: str
    strength: int
    bssid: str = ""
    flags: int = 0
    wpa: int = 0
    rsn: int = 0
    valid_for: set[str] = field(default_factory=set)

    def get_ssid(self) -> GLib.Bytes | None:
        return GLib.Bytes.new(self.name.encode()) if self.name else None

    def get_strength(self) -> int:
        return self.strength

    def get_bssid(self) -> str:
        return self.bssid

    def get_flags(self) -> int:
        return self.flags

    def get_wpa_flags(self) -> int:
        return self.wpa

    def get_rsn_flags(self) -> int:
        return self.rsn

    def connection_valid(self, connection: Profile) -> bool:
        return connection.id in self.valid_for


@dataclass
class Wireless:
    mode: str = "infrastructure"
    mac: str | None = None
    name: str = ""

    def get_ssid(self) -> GLib.Bytes:
        return GLib.Bytes.new(self.name.encode())

    def get_mode(self) -> str:
        return self.mode

    def get_mac_address(self) -> str | None:
        return self.mac


@dataclass
class ConnectionSetting:
    stamp: int = 0
    interface: str | None = None

    def get_timestamp(self) -> int:
        return self.stamp

    def get_interface_name(self) -> str | None:
        return self.interface


@dataclass(eq=False)
class Profile:
    id: str
    uuid: str = "00000000-0000"
    stamp: int = 0
    wireless: Wireless | None = None
    interface: str | None = None

    def get_id(self) -> str:
        return self.id

    def get_uuid(self) -> str:
        return self.uuid

    def get_setting_connection(self) -> ConnectionSetting:
        return ConnectionSetting(self.stamp, self.interface)

    def get_setting_wireless(self) -> Wireless | None:
        return self.wireless


@dataclass
class Active:
    connection: Profile

    def get_connection(self) -> Profile:
        return self.connection


@dataclass
class Adapter:
    points: list[Point]
    active: Point | None = None
    mode: int = INFRA
    mac: str = "11:22:33:44:55:66"
    iface: str = "wlan0"

    def get_access_points(self) -> list[Point]:
        return self.points

    def get_active_access_point(self) -> Point | None:
        return self.active

    def get_mode(self) -> int:
        return self.mode

    def get_permanent_hw_address(self) -> str:
        return self.mac

    def get_iface(self) -> str:
        return self.iface


@pytest.mark.parametrize(
    ("freq", "text"), [(0, ""), (2412, "2.4 GHz"), (2999, "2.4 GHz"), (5180, "5 GHz"), (5955, "6 GHz")]
)
def test_band(freq: int, text: str) -> None:
    assert network.band(freq) == text


@pytest.mark.parametrize(
    ("point", "text"),
    [
        (Point("open", 50), "--"),
        (Point("wep", 50, flags=PRIVACY), "WEP"),
        (Point("wpa2", 50, rsn=SEC.KEY_MGMT_PSK), "WPA2"),
        (Point("mixed", 50, wpa=SEC.KEY_MGMT_PSK, rsn=SEC.KEY_MGMT_PSK), "WPA1 WPA2"),
        (Point("wpa3", 50, rsn=SEC.KEY_MGMT_SAE), "WPA3"),
        (Point("transition", 50, rsn=SEC.KEY_MGMT_PSK | SEC.KEY_MGMT_SAE), "WPA2 WPA3"),
        (Point("work", 50, rsn=SEC.KEY_MGMT_802_1X), "802.1X"),
        (Point("owe", 50, rsn=SEC.KEY_MGMT_OWE), "OWE"),
    ],
)
def test_security_is_worded_as_networkmanager_dmenu_did(point: Point, text: str) -> None:
    assert network.security(point) == text


def test_names_are_unique_by_last_use_then_uuid() -> None:
    profiles = [
        Profile("Home", "aaaaaaaa-1", stamp=1_700_000_000),
        Profile("Home", "bbbbbbbb-2", stamp=0),
        Profile("Cafe", "cccccccc-3"),
        Profile("Twin", "dddddddd-4"),
        Profile("Twin", "eeeeeeee-5"),
    ]
    names = network.unique_names(profiles)
    assert names[0].startswith("Home (last used 2023-11-1")
    assert names[1:] == ["Home (never used)", "Cafe", "Twin (never used, dddddddd)", "Twin (never used, eeeeeeee)"]


def test_a_profile_is_for_the_adapter_by_mac_then_interface_else_any() -> None:
    adapter = Adapter([])
    assert network.matches_adapter(Profile("a", wireless=Wireless(mac="11:22:33:44:55:66")), adapter)
    assert not network.matches_adapter(Profile("b", wireless=Wireless(mac="99:99:99:99:99:99")), adapter)
    assert network.matches_adapter(Profile("c", wireless=Wireless(), interface="wlan0"), adapter)
    assert not network.matches_adapter(Profile("d", wireless=Wireless(), interface="wlan1"), adapter)
    assert network.matches_adapter(Profile("e", wireless=Wireless()), adapter)


def test_one_access_point_per_network_strongest_first_and_the_one_in_use_kept() -> None:
    home_near = Point("Home", 40, "aa:01", valid_for={"Home"})
    home_far = Point("Home", 90, "aa:02")  # stronger, but not the one in use: the same network is listed once
    cafe_weak, cafe = Point("Cafe", 20, "bb:01"), Point("Cafe", 70, "bb:02")
    hidden = Point("", 30, "cc:01")
    home = Profile("Home", wireless=Wireless())
    found = network.access_points(
        Adapter([cafe_weak, home_near, home_far, cafe, hidden], active=home_near), [Active(home)], [home]
    )
    assert found.points == [cafe, home_near, hidden]
    assert found.active is home_near
    assert found.active_connection == Active(home)


def test_a_hotspot_adapter_lists_no_network_in_use() -> None:
    mine = Point("Laptop hotspot", 100, "dd:01")
    other = Point("Cafe", 50, "dd:02")
    found = network.access_points(Adapter([mine, other], active=mine, mode=AP_MODE), [], [])
    assert found.points == [other]
    assert found.active is None


def test_internal_links_are_found_by_their_usb_product(tmp_path: Path) -> None:
    for name, product, address in (("t2br0", "Apple T2 Controller", "ac:de:48:00:11:22"), ("wlan0", "", "")):
        device = tmp_path / "devices" / name
        (device / "net").mkdir(parents=True)
        if product:
            (device / "product").write_text(product + "\n")
        link = tmp_path / "net" / name
        link.mkdir(parents=True)
        (link / "device").symlink_to(device / "net")
        (link / "address").write_text(address + "\n")
    assert network.internal_links(tmp_path / "net") == ({"t2br0"}, {"AC:DE:48:00:11:22"})
    assert network.internal_links(tmp_path / "missing") == (set(), set())


@pytest.mark.parametrize(
    ("sec", "key_mgmt"), [("WPA2", "wpa-psk"), ("WPA1 WPA2", "wpa-psk"), ("WPA3", "sae"), ("WEP", "none"), ("--", None)]
)
def test_a_new_network_profile_leaves_the_password_to_the_agent(sec: str, key_mgmt: str | None) -> None:
    profile = network.new_profile(Point("Cafe", 50), Adapter([]), sec)
    assert profile.get_id() == "Cafe"
    assert NM.utils_ssid_to_utf8(profile.get_setting_wireless().get_ssid().get_data()) == "Cafe"
    assert profile.get_setting_wireless().get_mac_address() == "11:22:33:44:55:66"
    secured = profile.get_setting_wireless_security()
    if key_mgmt is None:
        assert secured is None
    else:
        assert secured.get_key_mgmt() == key_mgmt
        assert not secured.get_psk()
        assert not secured.get_wep_key(0)


class Device:
    """A Wi-Fi device as libnm hands it over: its state, and a state-changed signal."""

    def __init__(self, state: int) -> None:
        self.state, self.next_id = state, 1
        self.handlers: dict[int, Callable[[Device, int, int, int], None]] = {}

    def get_state(self) -> int:
        return self.state

    def get_iface(self) -> str:
        return "wlan0"

    def connect(self, signal: str, handler: Callable[[Device, int, int, int], None]) -> int:
        assert signal == "state-changed"
        self.handlers[self.next_id] = handler
        self.next_id += 1
        return self.next_id - 1

    def handler_disconnect(self, handler: int) -> None:
        self.handlers.pop(handler, None)  # GObject only warns about an id it no longer has

    def become(self, state: int) -> None:
        old, self.state = self.state, state
        for handler in list(self.handlers.values()):
            handler(self, state, old, 0)


def watched(device: Device, monkeypatch: pytest.MonkeyPatch, *, finish_after_ms: int | None) -> list[str]:
    """What the flyout says about an activation of ``device`` (finishing after ``finish_after_ms``, or never)."""
    monkeypatch.setattr(network, "ACTIVATION_WAIT_S", 1)
    told: list[str] = []

    def notify(summary: str, _body: str, _urgency: Urgency | None, _timeout_ms: int) -> None:
        told.append(summary)

    flyout = network.NetworkFlyout.__new__(network.NetworkFlyout)  # the watch needs no window
    flyout.notify = notify
    flyout._watch_activation(None, device)

    def finish() -> bool:
        device.become(NM.DeviceState.ACTIVATED)
        return False

    if finish_after_ms is not None:
        GLib.timeout_add(finish_after_ms, finish)
    loop = GLib.MainLoop()
    # timeout_add_seconds fires within the second after the one asked for (GLib groups such wakeups)
    GLib.timeout_add(WATCH_SETTLE_MS, loop.quit)
    loop.run()
    return told


def test_an_activation_that_never_finishes_is_told(monkeypatch: pytest.MonkeyPatch) -> None:
    device = Device(NM.DeviceState.PREPARE)
    assert watched(device, monkeypatch, finish_after_ms=None) == ["wlan0 did not finish activating"]
    assert device.handlers == {}  # it stopped following the device


def test_an_activation_that_finishes_is_not_told(monkeypatch: pytest.MonkeyPatch) -> None:
    device = Device(NM.DeviceState.PREPARE)
    assert watched(device, monkeypatch, finish_after_ms=200) == []
    assert device.handlers == {}


def test_an_already_active_device_is_not_watched(monkeypatch: pytest.MonkeyPatch) -> None:
    device = Device(NM.DeviceState.ACTIVATED)
    assert watched(device, monkeypatch, finish_after_ms=None) == []
    assert device.handlers == {}


@dataclass(eq=False)
class Typed(Profile):
    """A saved profile of a given type, as the flyout's rows read it."""

    kind: str = NM.SETTING_WIRELESS_SETTING_NAME

    def is_type(self, kind: str) -> bool:
        return self.kind == kind

    def get_setting_vpn(self) -> None:
        return None

    def get_setting_wired(self) -> None:
        return None

    def get_interface_name(self) -> str | None:
        return self.interface


@dataclass
class Client:
    """NetworkManager as the flyout reads it, recording what it is asked to change."""

    connections: list[Typed] = field(default_factory=list)
    wifi: bool = True
    networking: bool = True
    wwan: bool = False
    asked: list[tuple[str, object]] = field(default_factory=list)

    def get_connections(self) -> list[Typed]:
        return self.connections

    def get_active_connections(self) -> list[object]:
        return []

    def get_devices(self) -> list[object]:
        return []  # no Wi-Fi adapter

    def wireless_get_enabled(self) -> bool:
        return self.wifi

    def networking_get_enabled(self) -> bool:
        return self.networking

    def wwan_get_enabled(self) -> bool:
        return self.wwan

    def get_connectivity(self) -> int:
        return int(NM.ConnectivityState.FULL)

    def dbus_set_property(self, _path: str, _iface: str, name: str, value: GLib.Variant, *_rest: object) -> None:
        self.asked.append((name, value.unpack()))

    def dbus_call(self, _path: str, _iface: str, method: str, params: GLib.Variant, *_rest: object) -> None:
        self.asked.append((method, params.unpack()))


def flyout_for(
    client: Client, installed: AbstractSet[str] = frozenset()
) -> tuple[network.NetworkFlyout, list[str], list[list[str]]]:
    """A flyout reading ``client`` (no window), what it says and what it starts."""
    told: list[str] = []
    started: list[list[str]] = []

    def notify(summary: str, _body: str, _urgency: Urgency | None, _timeout_ms: int) -> None:
        told.append(summary)

    flyout = network.NetworkFlyout.__new__(network.NetworkFlyout)
    flyout.client, flyout.notify = client, notify
    flyout.desktop = network.Desktop(lambda _page: None, started.append, (set(), set()), installed.__contains__)
    return flyout, told, started


def choose(flyout: network.NetworkFlyout, label: str) -> None:
    """Run the row labelled ``label``."""
    action = next(i.action for s in flyout.build() for i in s.items if i.cells.get("label") == label)
    assert action is not None
    action()


def shown(flyout: network.NetworkFlyout) -> list[str]:
    return [i.cells.get("name", i.cells.get("label", "")) for s in flyout.build() for i in s.items]


def test_with_nothing_to_list_it_says_so_and_offers_wifi_and_networking_on() -> None:
    client = Client(wifi=False, networking=False)
    flyout, told, _started = flyout_for(client)
    sections = flyout.build()
    assert shown(flyout) == [
        "No networks found (Wi-Fi off or out of range)",
        "No VPN profiles yet: add or import one…",
        "Turn Wi-Fi on",
        "Turn networking on",
        "Open Wi-Fi login page (hotel, airport, café)",
        "Saved connections…",
        "Network settings: edit, add or import VPN…",
        "Forget a saved connection…",
    ]
    choose(flyout, "No VPN profiles yet: add or import one…")  # the network settings: none is installed here
    assert sections[1].items[0].action is not None
    choose(flyout, "Turn Wi-Fi on")
    choose(flyout, "Turn networking on")
    assert client.asked == [("WirelessEnabled", True), ("Enable", (True,))]
    assert told == ["No network connection editor installed", "WiFi enabled", "Networking enabled"]


def test_profiles_without_a_heading_are_listed_as_networkmanager_dmenu_named_them() -> None:
    client = Client(
        connections=[
            Typed("Phone", kind=NM.SETTING_BLUETOOTH_SETTING_NAME),
            Typed("Lab", kind=NM.SETTING_VLAN_SETTING_NAME),
            Typed("Carrier", kind=NM.SETTING_GSM_SETTING_NAME),
            Typed("Share", wireless=Wireless(mode="ap", name="Laptop")),
        ]
    )
    flyout, told, _started = flyout_for(client, {"ModemManager"})
    actions = shown(flyout)[shown(flyout).index("No VPN profiles yet: add or import one…") + 1 :]
    assert actions[:5] == [
        "Rescan Wi-Fi networks",
        "Open Wi-Fi login page (hotel, airport, café)",
        "Show current Wi-Fi password",
        "Saved connections…",
        "Network settings: edit, add or import VPN…",
    ]
    assert actions[-5:] == ["Lab:VLAN", "Carrier:GSM", "Phone:Bluetooth", "Enable WWAN", "Share 'Laptop':Hotspot"]
    choose(flyout, "Enable WWAN")
    assert client.asked == [("WwanEnabled", True)]
    assert told == ["Wwan enabled"]


@pytest.mark.parametrize(
    ("installed", "started"),
    [({"nm-connection-editor", "nmtui"}, ["nm-connection-editor"]), ({"nmtui"}, ["kitty", "-e", "nmtui"])],
)
def test_network_settings_opens_the_editor_else_nmtui(installed: set[str], started: list[str]) -> None:
    flyout, _told, ran = flyout_for(Client(), installed)
    flyout.editor()
    assert ran == [started]
