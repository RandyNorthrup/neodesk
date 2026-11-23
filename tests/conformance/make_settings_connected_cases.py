"""Write the conformance cases of Settings' connected pages from the Python implementation (the reference).

Sound: what ``pw-dump`` output reads as (devices, volumes, balance, streams, cards, the "unreadable" refusals), the
commands each change runs, the priority rules file and its order line, app labels. Network: typed fixed addresses
(``parse_fixed``, ``format_fixed``, ``_parse_manual``), names and passwords, each edit's checks and the settings it
saves (as ``details`` reads them back), ``details`` of saved connections, ``networks`` from access points, device
states, the connection a new network is added with. Bluetooth: devices and the adapter from ``GetManagedObjects``,
names, pairing codes. Password agent: ``needed``, the secrets layout, how the broker answers. The pages' rows for
varied states. The native pages must give the same for every case
(crates/neodesk-shell/tests/settings_connected_conformance.rs).

Run: .venv/bin/python tests/conformance/make_settings_connected_cases.py
"""

import json
import sys
import tempfile
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from gi.repository import GLib

from neodesk.settings import controls as c
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import network as net
from neodesk.settings.backends import password_agent as pa
from neodesk.settings.backends import sound as snd
from neodesk.settings.pages import bluetooth as bluetooth_page
from neodesk.settings.pages import network as network_page
from neodesk.settings.pages import sound as sound_page
from neodesk.ui import prompt

OUT = Path(__file__).with_name("settings_connected_cases.json")
FIXTURE = Path(__file__).parents[1] / "fixtures" / "pipewire" / "dump.json"
NM: Any = net.NM
type NMObject = Any  # an opaque libnm object
UUID = "11111111-1111-4111-8111-111111111111"
SETTINGS_TYPE = GLib.VariantType.new("a{sa{sv}}")
type Case = dict[str, Any]


def outcome(action: Callable[..., object], *args: object, **kwargs: object) -> Case:
    """{"ok": action(*args, **kwargs)} or {"error": message} (SettingError or ValueError)."""
    try:
        return {"ok": action(*args, **kwargs)}
    except (c.SettingError, ValueError) as err:
        return {"error": str(err)}


def plain(value: object) -> object:
    """An unpacked GVariant as JSON (bytes as lists of numbers)."""
    if isinstance(value, bytes):
        return list(value)
    if isinstance(value, dict):
        return {str(k): plain(v) for k, v in value.items()}
    if isinstance(value, list | tuple):
        return [plain(v) for v in value]
    return value


# Sound -----------------------------------------------------------------------------------------------------------


def node(oid: object, media: str, props: Case | None = None, params: Case | None = None) -> Case:
    info: Case = {"props": {"media.class": media, **(props or {})}}
    if params is not None:
        info["params"] = params
    return {"id": oid, "type": "PipeWire:Interface:Node", "info": info}


def card(oid: object, props: Case, params: Case) -> Case:
    return {"id": oid, "type": "PipeWire:Interface:Device", "info": {"props": props, "params": params}}


def metadata(entries: list[object], name: object = "default") -> Case:
    return {"id": 30, "type": "PipeWire:Interface:Metadata", "props": {"metadata.name": name}, "metadata": entries}


def volumes(channels: list[object], *, mute: object = False) -> Case:
    return {"Props": [{"volume": 1.0}, {"channelVolumes": channels, "mute": mute}]}


SINK = "Audio/Sink"
DUMPS: list[object] = [
    "{not json",
    '{"a": 1}',
    "[]",
    '[1, "x", null]',
    [node(5, SINK, {"node.name": "a"})],
    [node(None, SINK)],
    [node("61", SINK, {"node.name": "a"})],
    [node(60.7, SINK, {"node.name": "a"})],
    [node("sixty", SINK)],
    [node(1, "Audio/Source/Virtual"), node(2, "Video/Source"), {"id": 3, "type": "PipeWire:Interface:Port"}],
    [
        metadata([{"key": "default.audio.sink", "value": {"name": "b"}}, {"key": "x", "value": "plain"}]),
        node(1, SINK, {"node.name": "a", "node.description": "A"}, volumes([0.5, 0.25])),
        node(2, SINK, {"node.name": "b", "node.description": ""}, volumes([1, 0.0, 0.125], mute=1)),
        node(3, "Audio/Source", {"node.name": "m", "device.id": 40}, volumes([0.0])),
        node(4, SINK, {"node.name": 7}, {"Props": [{"channelVolumes": [0.3, "x", True, None]}]}),
        node(5, SINK, {"node.name": "e"}, {"Props": "nope"}),
    ],
    [metadata([{"value": {"name": "b"}}])],
    [metadata([{"key": 5, "value": {"name": "b"}}], name="other"), metadata([{"key": 5, "value": {"name": "b"}}])],
    [
        node(10, "Stream/Output/Audio", {"application.name": "Zed", "node.name": "z"}, volumes([0.729])),
        node(11, "Stream/Output/Audio", {"application.name": "", "node.name": "fallback"}, volumes([0.001])),
        node(12, "Stream/Output/Audio", {}, volumes([], mute="yes")),
        node(13, "Stream/Output/Audio", {"application.name": "alpha"}, volumes([8.0])),
    ],
    [
        card(
            40,
            {"media.class": "Audio/Device", "device.name": "alsa_card", "device.api": "alsa"},
            {
                "EnumProfile": [
                    {"index": 0, "name": "off", "available": "yes"},
                    {"index": 1, "name": "HiFi", "description": "", "available": "no"},
                    {"index": "2", "name": "bad"},
                    {"name": "no index"},
                    {"index": 3, "description": "Three", "available": "unknown"},
                ],
                "Profile": [{"index": 3}],
            },
        ),
        card(41, {"media.class": "Audio/Device", "device.description": "BT", "device.api": "bluez5"}, {}),
        card(42, {"media.class": "Audio/Device"}, {"Profile": [{"index": "1"}]}),
        card(43, {"media.class": "Video/Device"}, {}),
    ],
]


def snapshot_json(found: snd.Snapshot) -> Case:
    return {
        "devices": [
            {
                "id": d.id,
                "name": d.name,
                "description": d.description,
                "kind": d.kind,
                "channels": list(d.channels),
                "muted": d.muted,
                "default": d.default,
                "card": d.card,
                "volume": d.volume,
                "balance": d.balance,
            }
            for d in found.devices
        ],
        "streams": [{"id": s.id, "app": s.app, "volume": s.volume, "muted": s.muted} for s in found.streams],
        "cards": [
            {
                "id": k.id,
                "description": k.description,
                "bluetooth": k.bluetooth,
                "profiles": [
                    {"index": p.index, "name": p.name, "description": p.description, "available": p.available}
                    for p in k.profiles
                ],
                "active": k.active,
            }
            for k in found.cards
        ],
    }


def parsed_json(text: str) -> Case:
    return snapshot_json(snd.parse(text))


def sound_parse() -> list[Case]:
    dumps = [*DUMPS, FIXTURE.read_text(encoding="utf-8")]
    found: list[Case] = []
    for dump in dumps:
        text = dump if isinstance(dump, str) else json.dumps(dump)
        found.append({"dump": text, "result": outcome(parsed_json, text)})
    return found


class Recorder:
    def __init__(self, dump: str) -> None:
        self.dump = dump
        self.calls: list[list[str]] = []

    def __call__(self, args: Sequence[str]) -> str:
        if list(args) == ["pw-dump"]:
            return self.dump
        self.calls.append(list(args))
        return ""


def recorded(method: str, *args: object) -> Case:
    """What ``Sound.method(*args)`` returns (or refuses) and the commands it runs."""
    with tempfile.TemporaryDirectory() as home:
        recorder = Recorder(FIXTURE.read_text(encoding="utf-8"))
        result = outcome(getattr(snd.Sound(Path(home), recorder), method), *args)
        return {"result": result, "calls": recorder.calls}


def device(name: str, kind: str, channels: list[float]) -> snd.Device:
    return snd.Device(1, name, f"{name} device", kind, tuple(channels), False, False, None)


VOLUME_INPUTS = (0.0, 0.004, 0.005, 0.555, 0.565, 0.125, 1.0, 1.5, 1.5000001, -0.01, 1.51)
BALANCE_DEVICES = (
    ("speaker", SINK, [0.064, 0.064]),
    ("mic", "Audio/Source", [0.125, 0.027]),
    ("mono", SINK, [0.5]),
    ("silent", SINK, [0.0, 0.0]),
    ("loud", SINK, [1.0, 3.375]),
)
BALANCES = (-1.0, -0.5, -0.25, 0.0, 0.125, 0.5, 1.0, 1.5, -1.01)


def commands() -> Case:
    return {
        "volume": [{"node": 60, "volume": v, **recorded("set_volume", 60, v)} for v in VOLUME_INPUTS],
        "mute": [{"node": 7, "muted": m, **recorded("set_mute", 7, m)} for m in (False, True)],
        "default": [{"node": 63, **recorded("set_default", 63)}],
        "balance": [
            {
                "device": {"name": n, "kind": k, "channels": ch},
                "balance": b,
                **recorded("set_balance", device(n, k, ch), b),
            }
            for n, k, ch in BALANCE_DEVICES
            for b in BALANCES
        ],
        "profile": [
            {"card": k, "index": i, **recorded("set_profile", k, i)}
            for k, i in ((50, 3), (50, 0), (50, 9), (999, 1), (41, 1), (41, 0), (40, 2))
        ],
    }


PRIORITY_NAMES: tuple[list[str], ...] = (
    [],
    ["alsa_output.speaker"],
    ["bluez_output.headphones", 'odd "name"', "é\\ünicode", "tab\there"],
)
ORDER_TEXTS = (
    "",
    "nothing here\n",
    '# neodesk-order: ["a", "b"]\n',
    '# neodesk-order: ["a", 5, null, "b"]',
    "# neodesk-order: {broken\n",
    "# neodesk-order: 5\n",
    '# neodesk-order: "ab"\n',
    '# neodesk-order: {"a": 1}\n',
    'x\r# neodesk-order: ["after a carriage return"]\r\n',
    'x\x0b# neodesk-order: ["after a vertical tab"]',
    '#  neodesk-order: ["no"]\n# neodesk-order: ["first"]\n# neodesk-order: ["second"]\n',
    '# neodesk-order:  [ "spaced" ] \n',
)


def priority() -> Case:
    texts: list[Case] = []
    for names in PRIORITY_NAMES:
        with tempfile.TemporaryDirectory() as home:
            sound = snd.Sound(Path(home), Recorder("[]"))
            sound.set_priority(names)
            texts.append({"names": names, "text": sound.priority_path.read_text(encoding="utf-8")})
    orders: list[Case] = []
    for text in ORDER_TEXTS:
        with tempfile.TemporaryDirectory() as home:
            sound = snd.Sound(Path(home), Recorder("[]"))
            sound.priority_path.parent.mkdir(parents=True)
            sound.priority_path.write_text(text, encoding="utf-8")
            orders.append({"text": text, "names": sound.priority()})
    return {"texts": texts, "orders": orders}


def app_labels() -> list[Case]:
    lists: tuple[list[str], ...] = (
        [],
        ["mpv"],
        ["Firefox", "Firefox", "mpv"],
        ["a", "b", "a", "c", "a", "b"],
        ["x 1", "x", "x"],
    )
    return [
        {"apps": apps, "labels": sound_page.app_labels([snd.Stream(i, a, 1.0, False) for i, a in enumerate(apps)])}
        for apps in lists
    ]


# Network ---------------------------------------------------------------------------------------------------------


def manual_json(manual: net.ManualIp | None) -> Case | None:
    return None if manual is None else {"address": manual.address, "gateway": manual.gateway, "dns": manual.dns}


FIXED_TEXTS = (
    "",
    "10.0.0.2/8",
    "192.168.1.20/24, 192.168.1.1, 1.1.1.1, 9.9.9.9",
    " a , b ,, c ",
    "x,",
    ",,,",
    "2001:db8::20/64, 2001:db8::1, 2001:db8::53",
)
MANUALS = (
    None,
    ("192.168.1.20/24", "192.168.1.1", "1.1.1.1 9.9.9.9"),
    ("192.168.1.20/24", "192.168.1.1", "1.1.1.1, 9.9.9.9"),
    (" 10.0.0.2/255.255.255.0 ", " ", ""),
    ("10.0.0.2/0.0.0.255", "", ""),
    ("10.0.0.2", "", ""),
    ("10.0.0.2/33", "", ""),
    ("010.0.0.2/24", "", ""),
    ("nope", "", ""),
    ("", "", ""),
    ("10.0.0.2/24", "nope", ""),
    ("10.0.0.2/24", "", "1.1.1.1 nope"),
    ("10.0.0.2/24", "2001:db8::1", ""),
    ("2001:db8::5/64", "", "1.1.1.1"),
    ("2001:db8::5/64", "10.0.0.1", "1.1.1.1 2001:db8::53"),
    ("2001:db8::20/64", "2001:db8::1", "2001:db8::53"),
    ("2001:DB8:0:0:0:0:0:20/64", "::FFFF:1.2.3.4", "::1.2.3.4"),
    ("fe80::1%eth0/64", "fe80::1%eth0", "fe80::53%wlan0"),
    ("fe80::1%/64", "", ""),
    ("1:2:3:4:5:6:7:8:9/64", "", ""),
    ("::/0", "::", "::"),
    ("10.0.0.2/24/8", "", ""),
    ("10.0.0.2/24", "", "1.1.1.1\u2003\x1c8.8.8.8"),
)


def interface_json(fixed: tuple[Any, Any, list[str]]) -> Case:
    interface, gateway, servers = fixed
    return {
        "interface": str(interface),
        "address": str(interface.ip),
        "prefix": interface.network.prefixlen,
        "gateway": None if gateway is None else str(gateway),
        "servers": servers,
    }


def network_texts() -> Case:
    def parse(family: int, manual: tuple[str, str, str] | None) -> Case:
        typed = net.ManualIp(*manual) if manual is not None else None
        return outcome(lambda: interface_json(net._parse_manual(typed, family)))

    return {
        "parse_fixed": [{"text": t, "manual": manual_json(network_page.parse_fixed(t))} for t in FIXED_TEXTS],
        "format_fixed": [
            {"manual": manual_json(m), "text": network_page.format_fixed(m)}
            for m in (None, net.ManualIp("", "", ""), net.ManualIp("a/1", "", " x  y "), net.ManualIp("a", "g", ""))
        ],
        "parse_manual": [
            {"family": f, "manual": manual_json(net.ManualIp(*m) if m else None), "result": parse(f, m)}
            for m in MANUALS
            for f in (net.IPV4, net.IPV6)
        ],
        "ssid": [
            {"ssid": s, "result": outcome(lambda s=s: net._check_ssid(s))}
            for s in ("", "  ", "\u2003", "a", "x" * 32, "x" * 33, "é" * 16, "é" * 17, " padded ")
        ],
    }


@dataclass(frozen=True)
class AccessPoint:
    path: str
    ssid: bytes | None
    strength: int
    flags: int = 0
    wpa: int = 0
    rsn: int = 0

    def get_ssid(self) -> GLib.Bytes | None:
        return GLib.Bytes.new(self.ssid) if self.ssid is not None else None

    def get_strength(self) -> int:
        return self.strength

    def get_flags(self) -> int:
        return self.flags

    def get_wpa_flags(self) -> int:
        return self.wpa

    def get_rsn_flags(self) -> int:
        return self.rsn

    def get_path(self) -> str:
        return self.path

    def as_json(self) -> Case:
        return {
            "path": self.path,
            "ssid": None if self.ssid is None else list(self.ssid),
            "strength": self.strength,
            "flags": self.flags,
            "wpa": self.wpa,
            "rsn": self.rsn,
        }


class Wifi(NM.DeviceWifi):  # type: ignore[misc, no-any-unimported]  # libnm's class is untyped
    def __init__(self, points: list[AccessPoint], active: AccessPoint | None = None) -> None:
        super().__init__()
        self.points, self.active = points, active

    def get_access_points(self) -> list[AccessPoint]:
        return self.points

    def get_active_access_point(self) -> AccessPoint | None:
        return self.active

    def get_path(self) -> str:
        return "/wifi"


def connection(text: str) -> NMObject:
    return NM.SimpleConnection.new_from_dbus(GLib.Variant.parse(SETTINGS_TYPE, text, None, None))


def wifi_profile(ssid: str, uuid: str = UUID) -> str:
    return (
        f"{{'connection': {{'id': <'{ssid}'>, 'uuid': <'{uuid}'>, 'type': <'802-11-wireless'>}}, "
        f"'802-11-wireless': {{'ssid': <b'{ssid}'>}}}}"
    )


class Client:
    def __init__(self, devices: list[Any] | None = None, connections: list[Any] | None = None) -> None:
        self.devices: list[Any] = devices or []
        self.connections: list[Any] = connections or []
        self.calls: list[Case] = []

    def get_devices(self) -> list[object]:
        return self.devices

    def get_connections(self) -> list[object]:
        return self.connections

    def get_active_connections(self) -> list[object]:
        return []

    def get_connection_by_uuid(self, uuid: str) -> object | None:
        return next((c for c in self.connections if c.get_uuid() == uuid), None)

    def activate_connection_async(self, profile: NMObject, _device: object, point: str | None, *_rest: object) -> None:
        self.calls.append({"activate": profile.get_id(), "point": point})

    def add_and_activate_connection_async(
        self, profile: NMObject, _device: object, point: str | None, *_rest: object
    ) -> None:
        settings = plain(profile.to_dbus(NM.ConnectionSerializationFlags.ALL).unpack())
        self.calls.append({"add": settings, "point": point})


def strongest_points() -> list[AccessPoint]:
    return [
        AccessPoint("/ap/1", b"Home", 40, wpa=0x100),
        AccessPoint("/ap/2", b"Home", 70, rsn=0x100),
        AccessPoint("/ap/3", b"Cafe", 70),
        AccessPoint("/ap/4", b"cafe", 70, flags=1),
        AccessPoint("/ap/5", None, 99),
        AccessPoint("/ap/6", b"", 98),
        AccessPoint("/ap/7", b"Caf\xe9", 10),
        AccessPoint("/ap/8", "Wi-Fi ✓".encode(), 70),
        AccessPoint("/ap/9", b"Zed", 70),
        AccessPoint("/ap/10", b"Ho\x00me", 30),
        AccessPoint("/ap/11", b"\x00x", 97),
    ]


def networks() -> list[Case]:
    found: list[Case] = []
    points = strongest_points()
    scenes: tuple[tuple[Any, ...], ...] = (
        ([(points, None)], ["Home"]),
        ([(points, points[0])], []),
        ([(points[:3], points[2]), (points[3:], points[6])], ["Café", "Zed", "Nowhere"]),
        ([], []),
    )
    for adapters, saved in scenes:
        devices = [Wifi(p, a) for p, a in adapters]
        client = Client(devices, [connection(wifi_profile(s)) for s in saved if s.isascii()])
        listed = net.Network(Path("/"), client).networks()
        found.append(
            {
                "adapters": [
                    {"active": a.path if a else None, "points": [p.as_json() for p in pts]} for pts, a in adapters
                ],
                "saved": [s for s in saved if s.isascii()],
                "networks": [
                    {"ssid": n.ssid, "strength": n.strength, "secured": n.secured, "active": n.active, "saved": n.saved}
                    for n in listed
                ],
            }
        )
    return found


def state_texts() -> list[Case]:
    class Device:
        def __init__(self, state: int) -> None:
            self.state = NM.DeviceState(state)

        def get_state(self) -> NMObject:
            return self.state

    states = (0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120)
    return [{"state": s, "text": net._state_text(Device(s))} for s in states]


def connect_cases() -> list[Case]:
    found: list[Case] = []
    home = connection(wifi_profile("Home"))
    scenes: tuple[tuple[Any, ...], ...] = (
        ("Home", "", False, [home]),
        ("Cafe", "", False, [home]),
        ("Cafe", "password1", False, [home]),
        ("Hidden", "", True, []),
        ("Café ✓", "p" * 63, True, []),
        ("Cafe", "short", False, []),
        ("Cafe", "p" * 64, False, []),
        ("Cafe", "é" * 8, False, []),
        ("", "", False, []),
        ("x" * 33, "", False, []),
    )
    for ssid, password, hidden, saved in scenes:
        client = Client([Wifi(strongest_points())], saved)
        result = outcome(
            lambda c=client, s=ssid, p=password, h=hidden: net.Network(Path("/"), c).connect_wifi(s, p, hidden=h)
        )
        found.append(
            {
                "ssid": ssid,
                "password": password,
                "hidden": hidden,
                "saved": [p.get_id() for p in saved],
                "result": result,
                "calls": client.calls,
            }
        )
    no_adapter = outcome(lambda: net.Network(Path("/"), Client()).connect_wifi("Cafe"))
    found.append(
        {
            "ssid": "Cafe",
            "password": "",
            "hidden": False,
            "saved": [],
            "result": no_adapter,
            "calls": [],
            "no_adapter": True,
        }
    )
    return found


def details_json(found: net.Details) -> Case:
    def ip(config: net.IpConfig) -> Case:
        return {"method": config.method, "manual": manual_json(config.manual)}

    return {
        "autoconnect": found.autoconnect,
        "metered": found.metered,
        "mac_policy": found.mac_policy,
        "proxy": found.proxy,
        "ip4": ip(found.ip4),
        "ip6": ip(found.ip6),
    }


BASE = f"'connection': {{'id': <'Saved'>, 'uuid': <'{UUID}'>, 'type': <'802-11-wireless'>"
WIFI = "'802-11-wireless': {'ssid': <b'Saved'>"
PROFILES = (
    f"{{{BASE}}}, {WIFI}}}}}",
    f"{{{BASE}, 'autoconnect': <false>, 'metered': <1>}}, {WIFI}, 'assigned-mac-address': <'random'>}}}}",
    f"{{{BASE}, 'metered': <2>}}, {WIFI}, 'assigned-mac-address': <'stable'>}}}}",
    f"{{{BASE}, 'metered': <0>}}, {WIFI}, 'cloned-mac-address': <[byte 0x11, 0xab, 0, 1, 2, 3]>}}}}",
    (
        f"{{{BASE}, 'autoconnect': <true>}}, {WIFI}, 'assigned-mac-address': <'permanent'>}}, "
        "'proxy': {'method': <1>, 'pac-url': <'http://proxy.example/p.pac'>}}"
    ),
    (
        f"{{{BASE}}}, {WIFI}}}, 'ipv4': {{'method': <'manual'>, 'address-data': <[{{'address': <'192.168.7.20'>, "
        "'prefix': <uint32 24>}, {'address': <'192.168.7.21'>, 'prefix': <uint32 24>}]>, 'gateway': <'192.168.7.1'>, "
        "'dns-data': <['1.1.1.1', '9.9.9.9']>}, 'ipv6': {'method': <'manual'>, 'address-data': <[{'address': "
        "<'2001:db8:0:0::20'>, 'prefix': <uint32 64>}]>, 'dns-data': <['2001:db8::53']>}}"
    ),
    (
        f"{{{BASE}}}, {WIFI}}}, 'ipv4': {{'method': <'manual'>, 'addresses': <[[uint32 0x1407a8c0, 24, "
        "0x0107a8c0]]>, 'dns': <[uint32 0x01010101]>}, 'ipv6': {'method': <'manual'>, 'addresses': <[([byte 0x20, "
        "0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x20], uint32 64, [byte 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, "
        "0, 0, 0, 0, 0])]>, 'dns': <[[byte 0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x53]]>}}"
    ),
    f"{{{BASE}}}, {WIFI}}}, 'ipv4': {{'method': <'link-local'>}}, 'ipv6': {{'method': <'ignore'>}}}}",
    (
        f"{{{BASE}}}, {WIFI}}}, 'ipv4': {{'method': <'auto'>, 'dns-search': <['example.com']>, "
        "'never-default': <true>}, 'ipv6': {'method': <'auto'>, 'never-default': <true>}}"
    ),
    (
        f"{{'connection': {{'id': <'wg'>, 'uuid': <'{UUID}'>, 'type': <'wireguard'>, 'interface-name': <'wg0'>}}, "
        "'wireguard': {}, 'ipv4': {'method': <'disabled'>}, 'ipv6': {'method': <'disabled'>}}"
    ),
    (
        f"{{'connection': {{'id': <'Office'>, 'uuid': <'{UUID}'>, 'type': <'vpn'>}}, 'vpn': {{'service-type': "
        "<'org.freedesktop.NetworkManager.openvpn'>}, 'proxy': {'method': <1>, 'pac-script': "
        "<'function FindProxyForURL(url, host) { return null; }'>}}"
    ),
)


class Remote(NM.SimpleConnection):  # type: ignore[misc, no-any-unimported]  # libnm's class is untyped
    """A saved connection whose saves are kept."""

    def __init__(self, base: NMObject) -> None:
        super().__init__()
        self.replace_settings_from_connection(base)
        self.saved: GLib.Variant | None = None

    def update2(self, settings: GLib.Variant, *_rest: object) -> None:
        self.saved = settings


EDITS: tuple[tuple[str, tuple[Any, ...]], ...] = (
    ("ip", (4, "manual", ("192.168.1.20/24", "192.168.1.1", "1.1.1.1 9.9.9.9"))),
    ("ip", (4, "auto", None)),
    ("ip", (4, "disabled", None)),
    ("ip", (6, "manual", ("2001:db8::20/64", "", ""))),
    ("ip", (6, "manual", ("fe80::1%eth0/64", "", ""))),
    ("ip", (6, "manual", ("2001:db8::20/64", "fe80::1%eth0", ""))),
    ("ip", (6, "manual", ("2001:db8::20/64", "", "2001:db8::53 fe80::1%eth0"))),
    ("ip", (6, "manual", ("2001:db8::20/64", "2001:db8::1", ""))),
    ("ip", (4, "manual", None)),
    ("ip", (4, "dhcp-please", None)),
    ("ip", (6, "disabled", None)),
    ("autoconnect", (False,)),
    ("metered", ("yes",)),
    ("metered", ("no",)),
    ("metered", ("sometimes",)),
    ("mac", ("random",)),
    ("mac", ("",)),
    ("mac", ("sometimes",)),
    ("proxy", (" http://proxy.example/p.pac ",)),
    ("proxy", ("",)),
    ("proxy", ("file:///etc/passwd",)),
)


def apply(backend: net.Network, kind: str, args: tuple[Any, ...]) -> None:
    match kind:
        case "ip":
            family, method, manual = args
            backend.set_ip(UUID, family, method, net.ManualIp(*manual) if manual else None)
        case "autoconnect":
            backend.set_autoconnect(UUID, args[0])
        case "metered":
            backend.set_metered(UUID, args[0])
        case "mac":
            backend.set_mac_policy(UUID, args[0])
        case _:
            backend.set_proxy(UUID, args[0])


def edits() -> list[Case]:
    found: list[Case] = []
    for text in PROFILES:
        for kind, args in EDITS:
            remote = Remote(connection(text))
            backend = net.Network(Path("/"), Client(connections=[remote]))

            def saved(b: net.Network = backend, r: Remote = remote, k: str = kind, a: tuple[Any, ...] = args) -> Case:
                apply(b, k, a)
                assert r.saved is not None
                return details_json(
                    net.Network(Path("/"), Client(connections=[connection(r.saved.print_(True))])).details(UUID)
                )

            found.append({"profile": text, "edit": kind, "args": list(args), "result": outcome(saved)})
    missing = net.Network(Path("/"), Client())
    found += [
        {"profile": None, "edit": kind, "args": list(args), "result": outcome(apply, missing, kind, args)}
        for kind, args in EDITS
    ]
    return found


def details() -> list[Case]:
    return [
        {
            "profile": text,
            "details": details_json(net.Network(Path("/"), Client(connections=[connection(text)])).details(UUID)),
        }
        for text in PROFILES
    ]


# Bluetooth -------------------------------------------------------------------------------------------------------

OBJECTS = (
    "@a{oa{sa{sv}}} {}",
    "{objectpath '/org/bluez': {'org.bluez.AgentManager1': @a{sv} {}}}",
    (
        "{objectpath '/org/bluez/hci1': {'org.bluez.Adapter1': {'Alias': <'second'>}}, objectpath '/org/bluez/hci0': "
        "{'org.bluez.Adapter1': {'Alias': <'laptop'>}}}"
    ),
    (
        "{objectpath '/org/bluez/hci0/dev_01': {'org.bluez.Device1': {'Alias': <'Phone'>, 'Address': <'AA:01'>, "
        "'Paired': <false>, 'Icon': <'phone'>}}, objectpath '/org/bluez/hci0/dev_02': {'org.bluez.Device1': "
        "{'Alias': <'speaker'>, 'Address': <'AA:02'>, 'Paired': <true>, 'Connected': <true>, 'Trusted': <true>, "
        "'Icon': <'audio-speakers'>}, 'org.bluez.Battery1': {'Percentage': <byte 80>}}, objectpath "
        "'/org/bluez/hci0/dev_03': {'org.bluez.Device1': {'Alias': <'AA-03'>, 'Address': <'AA:03'>, 'Paired': "
        "<false>}}, objectpath '/org/bluez/hci0/dev_04': {'org.bluez.Device1': {'Alias': <'AA-04'>, 'Address': "
        "<'AA:04'>, 'Paired': <true>}}, objectpath '/org/bluez/hci0/dev_05': {'org.bluez.Device1': {'Alias': <''>, "
        "'Name': <'Named'>, 'Address': <'AA:05'>, 'Paired': <true>, 'Icon': <''>}}, objectpath "
        "'/org/bluez/hci0/dev_06': {'org.bluez.Device1': {'Address': <'AA:06'>}}, objectpath "
        "'/org/bluez/hci0/dev_07': {'org.bluez.Device1': {'Alias': <'Apple'>, 'Address': <'AA:07'>, 'Paired': "
        "<true>}, 'org.bluez.Battery1': {}}, objectpath '/org/bluez/hci0/dev_08': {'org.bluez.Device1': {'Alias': "
        "<'apple'>, 'Address': <'AA:08'>, 'Paired': <true>, 'Connected': <true>}}}"
    ),
)


class Bus:
    def __init__(self, objects: GLib.Variant) -> None:
        self.objects = objects

    def call_sync(self, *_args: object) -> GLib.Variant:
        return GLib.Variant.new_tuple(self.objects)


def bluetooth() -> Case:
    def devices(text: str) -> Case:
        objects = GLib.Variant.parse(GLib.VariantType.new("a{oa{sa{sv}}}"), text, None, None)
        backend = bt.Bluetooth(Bus(objects))  # type: ignore[arg-type]
        listed = [
            {
                "path": d.path,
                "name": d.name,
                "address": d.address,
                "paired": d.paired,
                "connected": d.connected,
                "trusted": d.trusted,
                "icon": d.icon,
                "battery": d.battery,
            }
            for d in backend.devices()
        ]
        return {"objects": text, "adapter": backend.adapter(), "devices": listed}

    names = ("", " ", "desk", "  Randy's laptop ", "x" * 248, "x" * 249, " " + "x" * 248, "é" * 124, "é" * 125)
    empty = bt.Bluetooth(Bus(GLib.Variant.parse(GLib.VariantType.new("a{oa{sa{sv}}}"), "@a{oa{sa{sv}}} {}")))  # type: ignore[arg-type]
    codes = (
        "",
        "123456",
        " 000042 ",
        "999999",
        "1000000",
        "12a456",
        "\uff11\uff12\uff13\uff14\uff15\uff16",
        "12³456",
        "-1",
        "+5",
        "0",
    )
    return {
        "objects": [devices(t) for t in OBJECTS],
        "names": [{"name": n, "result": outcome(lambda n=n: empty.set_name(n))} for n in names],
        "passkeys": [{"text": t, "result": outcome(lambda t=t: bt.passkey(t))} for t in codes],
    }


# Password agent --------------------------------------------------------------------------------------------------

CONNECTIONS = (
    (
        f"{{'connection': {{'id': <'HomeNet'>, 'uuid': <'{UUID}'>, 'type': <'802-11-wireless'>}}, "
        "'802-11-wireless': {'ssid': <b'HomeNet'>}, '802-11-wireless-security': {'key-mgmt': <'wpa-psk'>}}"
    ),
    (
        f"{{'connection': {{'id': <'HomeNet'>, 'uuid': <'{UUID}'>, 'type': <'802-11-wireless'>}}, "
        "'802-11-wireless': {'ssid': <b'HomeNet'>}, '802-11-wireless-security': {'key-mgmt': <'sae'>}}"
    ),
    (
        f"{{'connection': {{'id': <'Corp'>, 'uuid': <'{UUID}'>, 'type': <'802-11-wireless'>}}, "
        "'802-11-wireless': {'ssid': <b'Corp'>}, '802-11-wireless-security': {'key-mgmt': <'wpa-eap'>}, "
        "'802-1x': {'eap': <['peap']>, 'identity': <'me'>, 'phase2-auth': <'mschapv2'>}}"
    ),
    (
        f"{{'connection': {{'id': <'Open'>, 'uuid': <'{UUID}'>, 'type': <'802-11-wireless'>}}, "
        "'802-11-wireless': {'ssid': <b'Open'>}}"
    ),
    (
        f"{{'connection': {{'id': <'Office'>, 'uuid': <'{UUID}'>, 'type': <'vpn'>}}, 'vpn': {{'service-type': "
        "<'org.freedesktop.NetworkManager.openvpn'>, 'data': <{'connection-type': 'password-tls', "
        "'cert-pass-flags': '4'}>}}"
    ),
    (
        f"{{'connection': {{'id': <'Office'>, 'uuid': <'{UUID}'>, 'type': <'vpn'>}}, 'vpn': {{'service-type': "
        "<'org.freedesktop.NetworkManager.openvpn'>, 'data': <{'connection-type': 'tls'}>}}"
    ),
    (
        f"{{'connection': {{'id': <'Office'>, 'uuid': <'{UUID}'>, 'type': <'vpn'>}}, 'vpn': {{'service-type': "
        "<'org.freedesktop.NetworkManager.openvpn'>, 'data': <{'connection-type': '', 'password-flags': ' 4 ', "
        "'otp-flags': 'often'}>}}"
    ),
)
HINTS: tuple[list[str], ...] = ([], ["password", "otp", "x-vpn-message:Enter: your office password"], ["x-other:1"])
SETTINGS = ("802-11-wireless-security", "vpn", "802-1x")
FLAGS = (0, 1, 2, 3)


class Keyring:
    def __init__(self, saved: dict[str, str]) -> None:
        self.saved = saved

    def get(self, _uuid: str, _setting: str, key: str) -> str | None:
        return self.saved.get(key)

    def put(self, *_args: object) -> None:
        return

    def clear(self, *_args: object) -> None:
        return


def broker_outcome(text: str, setting: str, hints: list[str], flags: int, saved: dict[str, str]) -> Case:
    asked: list[prompt.Question] = []
    replies: list[Case] = []
    broker = pa.Broker(asked.append, lambda _q: None, Keyring(saved), lambda *_: None)  # type: ignore[arg-type]

    def reply(_agent: object, _connection: object, secrets: GLib.Variant | None, error: GLib.Error | None) -> None:
        if error is not None:
            replies.append({"error": NM.SecretAgentError(error.code).value_nick, "message": error.message})
        else:
            replies.append({"secrets": secrets.print_(True) if secrets is not None else None})

    broker.handle(pa.Request(None, connection(text), "/c/1", setting, hints, flags, reply))
    question = None
    if asked:
        q = asked[0]
        question = {
            "title": q.title,
            "message": q.message,
            "fields": [[f.key, f.label, f.secret] for f in q.fields],
            "confirm": q.confirm_label,
            "remember": q.remember_label,
        }
    return {"replies": replies, "question": question}


def fits(text: str, setting: str) -> bool:
    """NetworkManager asks for a VPN's secrets only of a VPN."""
    return setting != "vpn" or "'vpn':" in text


def password() -> Case:
    needed = [
        {
            "connection": text,
            "setting": setting,
            "hints": hints,
            "needed": list(pa.needed(connection(text), setting, hints)),
        }
        for text in CONNECTIONS
        for setting in SETTINGS
        if fits(text, setting)
        for hints in HINTS
    ]
    secrets = [
        {"setting": s, "values": v, "variant": pa.secrets_variant(s, dict(v)).print_(True)}
        for s in SETTINGS
        for v in ([], [["psk", "correct horse"]], [["password", "p"], ["otp", "1'2\"3"]])
    ]
    brokers = [
        {
            "connection": text,
            "setting": setting,
            "hints": hints,
            "flags": flags,
            "saved": saved,
            **broker_outcome(text, setting, hints, flags, saved),
        }
        for text in CONNECTIONS[::2]
        for setting in SETTINGS[:2]
        if fits(text, setting)
        for hints in HINTS[:2]
        for flags in FLAGS
        for saved in ({}, {"psk": "hunter22", "password": "p"}, {"password": "p"})
    ]
    return {"needed": needed, "secrets": secrets, "brokers": brokers}


# Pages -------------------------------------------------------------------------------------------------------------


def rows_json(rows: list[c.Row]) -> list[Case]:
    return [
        {
            "title": r.title,
            "detail": r.detail,
            "icon": r.icon,
            "actions": [[a.label, a.text_hint, a.secret, a.destructive] for a in r.actions],
        }
        for r in rows
    ]


class ListedNetwork:
    def __init__(self, found: list[net.WifiNetwork], vpns: list[net.Profile], wired: list[tuple[str, str]]) -> None:
        self.found, self.listed_vpns, self.listed_wired = found, vpns, wired

    def networks(self) -> list[net.WifiNetwork]:
        return self.found

    def vpns(self) -> list[net.Profile]:
        return self.listed_vpns

    def wired(self) -> list[tuple[str, str]]:
        return self.listed_wired

    def __getattr__(self, _name: str) -> Callable[..., str]:
        """The rows' actions (never run here)."""
        return lambda *_args, **_kwargs: ""


class ListedBluetooth:
    def __init__(self, found: list[bt.Device]) -> None:
        self.found = found

    def devices(self) -> list[bt.Device]:
        return self.found

    def __getattr__(self, _name: str) -> Callable[..., str]:
        """The rows' actions (never run here)."""
        return lambda *_args, **_kwargs: ""


def page_rows() -> Case:
    wifi = [
        net.WifiNetwork("A", 100, secured=True, active=True, saved=True),
        net.WifiNetwork("B", 0, secured=False, active=True, saved=False),
        net.WifiNetwork("C", 55, secured=True, active=False, saved=True),
        net.WifiNetwork("D", 55, secured=False, active=False, saved=True),
        net.WifiNetwork("E", 1, secured=True, active=False, saved=False),
        net.WifiNetwork("F", 99, secured=False, active=False, saved=False),
    ]
    vpns = [net.Profile("u1", "Office", "vpn", active=False), net.Profile("u2", "Home WG", "wireguard", active=True)]
    wired = [("eth0", "Connected"), ("enp3s0", "Cable unplugged")]
    devices = [
        bt.Device("/d/1", "Buds", "1", paired=True, connected=True, trusted=False, icon="audio-headphones", battery=0),
        bt.Device("/d/2", "Mouse", "2", paired=True, connected=True, trusted=True, icon="input-mouse", battery=None),
        bt.Device("/d/3", "Pad", "3", paired=True, connected=False, trusted=True, icon="input-gaming", battery=100),
        bt.Device("/d/4", "TV", "4", paired=False, connected=True, trusted=False, icon="video-display", battery=50),
        bt.Device("/d/5", "Watch", "5", paired=False, connected=False, trusted=True, icon="bluetooth", battery=7),
    ]
    page = network_page.NetworkPage(ListedNetwork(wifi, vpns, wired))  # type: ignore[arg-type]
    hidden = network_page.NetworkPage(ListedNetwork([], [], []))  # type: ignore[arg-type]
    blue = bluetooth_page.BluetoothPage(ListedBluetooth(devices))  # type: ignore[arg-type]
    named = network_page.NetworkPage(ListedNetwork([], [], []))  # type: ignore[arg-type]
    named.set_hidden_ssid("  Attic ")
    return {
        "wifi": [
            {"ssid": n.ssid, "strength": n.strength, "secured": n.secured, "active": n.active, "saved": n.saved}
            for n in wifi
        ],
        "vpns": [{"uuid": v.uuid, "name": v.name, "kind": v.kind, "active": v.active} for v in vpns],
        "wired": [list(w) for w in wired],
        "devices": [
            {
                "path": d.path,
                "name": d.name,
                "address": d.address,
                "paired": d.paired,
                "connected": d.connected,
                "trusted": d.trusted,
                "icon": d.icon,
                "battery": d.battery,
            }
            for d in devices
        ],
        "network_rows": rows_json(page.network_rows()),
        "vpn_rows": rows_json(page.vpn_rows()),
        "wired_rows": rows_json(page.wired_rows()),
        "hidden_rows": rows_json(hidden.hidden_rows()),
        "named_hidden_rows": rows_json(named.hidden_rows()),
        "device_rows": rows_json(blue.device_rows()),
        "trust_rows": rows_json(blue.trust_rows()),
    }


def make() -> Case:
    return {
        "sound_parse": sound_parse(),
        "commands": commands(),
        "priority": priority(),
        "app_labels": app_labels(),
        "network_texts": network_texts(),
        "networks": networks(),
        "states": state_texts(),
        "connect": connect_cases(),
        "details": details(),
        "edits": edits(),
        "bluetooth": bluetooth(),
        "password": password(),
        "rows": page_rows(),
    }


def main() -> int:
    OUT.write_text(json.dumps(make(), indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
