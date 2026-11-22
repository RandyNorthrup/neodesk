"""Write the shared services' conformance cases from the Python implementation (the reference while both exist).

Media players (``neodesk.osd.players``): which player the media keys control, what its card shows, and what a key
sends, over a scripted session bus. Backlights (``neodesk.settings.backends.backlight``): the arithmetic of a step, the
level read from a scripted sysfs tree, and what is asked of logind. The native services must give the same for every
case (crates/neodesk-services/tests/conformance.rs).

A bus value is written as its GVariant type and text (``GLib.Variant.print_``), which both implementations parse.
Run: .venv/bin/python tests/conformance/make_services_cases.py
"""

import json
import sys
import tempfile
from pathlib import Path
from typing import Any

from gi.repository import GLib

from neodesk.osd import players as mpris
from neodesk.settings.backends import backlight
from neodesk.settings.controls import SettingError

OUT = Path(__file__).with_name("services_cases.json")
CHROME = "org.mpris.MediaPlayer2.chromium.instance42"
SPOTIFY = "org.mpris.MediaPlayer2.spotify"
VLC = "org.mpris.MediaPlayer2.vlc"
PROXY = "org.mpris.MediaPlayer2.playerctld"
NO_ANSWER = "org.freedesktop.DBus.Error.NoReply: the bus did not answer"
NO_PROPERTY = "org.freedesktop.DBus.Error.InvalidArgs: no such property"
REFUSED = "org.mpris.MediaPlayer2.Error: not now"
DENIED = "org.freedesktop.DBus.Error.AccessDenied: not at the seat"
NO_NAME = "org.freedesktop.DBus.Error.ServiceUnknown: no such name"
type Case = dict[str, Any]


def var(type_: str, text: str) -> dict[str, str]:
    """A bus value, as both implementations read it."""
    return {"type": type_, "text": text}


def metadata(title: str | None, artist: str | None, *, artist_list: bool = True) -> dict[str, str]:
    """An MPRIS Metadata dictionary."""
    parts = []
    if title is not None:
        parts.append(f"'xesam:title': <{GLib.Variant('s', title).print_(False)}>")
    if artist is not None:
        value = GLib.Variant("as", [artist]) if artist_list else GLib.Variant("s", artist)
        parts.append(f"'xesam:artist': <{value.print_(False)}>")
    parts.append("'mpris:length': <int64 180000000>")
    return var("a{sv}", "{" + ", ".join(parts) + "}")


class FakeBus:
    """A session bus scripted by a case: players' properties, name owners, refusals; it records each call."""

    def __init__(self, case: Case) -> None:
        """Play ``case``."""
        self.case = case
        self.calls: list[list[str]] = []

    def call_sync(
        self,
        name: str,
        path: str,
        interface: str,
        method: str,
        args: GLib.Variant | None,
        _reply: GLib.VariantType | None,
        _flags: object,
        _timeout: int,
        _cancellable: object,
    ) -> GLib.Variant:
        """Answer as the scripted bus would."""
        unpacked = list(args.unpack()) if args is not None else []
        self.calls.append([name, path, interface, method, *[str(a) for a in unpacked]])
        failure = GLib.Error(NO_NAME)
        if name == mpris.BUS:
            if method == "ListNames":
                if self.case.get("list_fails"):
                    raise GLib.Error(NO_ANSWER)
                return GLib.Variant("(as)", (list(self.case["names"]),))
            owner = self.case["owners"].get(unpacked[0])
            if owner is None:
                raise failure
            return GLib.Variant("(s)", (owner,))
        player = self.case["players"].get(name)
        if player is None:
            raise failure
        if interface == mpris.PROPERTIES:
            value = player.get(unpacked[1])
            if value is None:
                raise GLib.Error(NO_PROPERTY)
            return GLib.Variant("(v)", (GLib.Variant.parse(GLib.VariantType(value["type"]), value["text"]),))
        if name in self.case.get("refuse", []):
            raise GLib.Error(REFUSED)
        return GLib.Variant("()", ())


def player(status: str | None, meta: dict[str, str] | None = None, identity: str | None = None) -> Case:
    """A player's properties."""
    found: Case = {}
    if status is not None:
        found["PlaybackStatus"] = var("s", GLib.Variant("s", status).print_(False))
    if meta is not None:
        found["Metadata"] = meta
    if identity is not None:
        found["Identity"] = var("s", GLib.Variant("s", identity).print_(False))
    return found


PLAYER_CASES: list[Case] = [
    {"names": [], "owners": {}, "players": {}, "recent": None},
    {"names": [], "owners": {}, "players": {}, "recent": None, "list_fails": True},
    {
        "names": [SPOTIFY, CHROME, "org.freedesktop.Notifications", PROXY],
        "owners": {SPOTIFY: ":1.10", CHROME: ":1.20", PROXY: ":1.30"},
        "players": {
            SPOTIFY: player("Paused", metadata("Song", "Band"), "Spotify"),
            CHROME: player("Playing", metadata("Video", None), "Chromium"),
            PROXY: player("Playing", metadata("Song", "Band")),
        },
        "recent": None,
    },
    {
        "names": [VLC, SPOTIFY, CHROME],
        "owners": {SPOTIFY: ":1.10", CHROME: ":1.20", VLC: ":1.5"},
        "players": {
            SPOTIFY: player("Paused", metadata("Song", "Band"), "Spotify"),
            CHROME: player("Paused", metadata("Video", "Channel", artist_list=False), ""),
            VLC: player("Stopped", None, "VLC media player"),
        },
        "recent": ":1.20",
    },
    {
        "names": [SPOTIFY, VLC],
        "owners": {SPOTIFY: ":1.10"},
        "players": {SPOTIFY: player(None, metadata(None, None)), VLC: player("Stopped", None, None)},
        "recent": ":1.99",
        "refuse": [SPOTIFY],
    },
    {
        "names": [CHROME],
        "owners": {CHROME: ":1.20"},
        "players": {CHROME: player("", metadata("", "A", artist_list=True), None)},
        "recent": None,
    },
]


def run_players(case: Case) -> Case:
    """What the reference makes of a scripted bus."""
    bus: Any = FakeBus(case)
    players = mpris.Players(bus)
    players.recent = case["recent"]
    found: Case = {}
    try:
        found["names"] = players.names()
        found["current"] = players.current()
    except mpris.PlayerError as err:
        found["error"] = str(err)
        return found
    found["states"] = {name: list(vars(players.state(name)).values()) for name in case["players"]}
    controls = {}
    for key in ("play-pause", "next", "previous"):
        bus.calls.clear()
        controls[key] = {"result": list(players.control(key)), "calls": bus.calls[:]}
    found["controls"] = controls
    try:
        players.control("stop")
    except mpris.PlayerError as err:
        found["unknown_key"] = str(err)
    return found


def changed_cases() -> list[Case]:
    """Which property changes make a player the recent one."""
    cases = []
    for sender, interface, props in [
        (":1.5", mpris.PLAYER, ["PlaybackStatus"]),
        (":1.6", mpris.PLAYER, ["Metadata", "Volume"]),
        (":1.7", mpris.PLAYER, ["Volume"]),
        (":1.8", mpris.ROOT, ["PlaybackStatus"]),
        (None, mpris.PLAYER, ["PlaybackStatus"]),
    ]:
        bus: Any = FakeBus({})
        players = mpris.Players(bus)
        told: list[str] = []
        subscribed: list[Any] = []
        bus.signal_subscribe = lambda *a, kept=subscribed: kept.append(a[-1])
        players.follow(told.append)
        params = GLib.Variant("(sa{sv}as)", (interface, {p: GLib.Variant("s", "x") for p in props}, []))
        subscribed[0](None, sender, mpris.PATH, mpris.PROPERTIES, "PropertiesChanged", params)
        cases.append({"sender": sender, "interface": interface, "props": props, "recent": players.recent, "told": told})
    return cases


class LogindBus:
    """logind, scripted: SetBrightness writes the new level into the fake sysfs (as the kernel would)."""

    def __init__(self, root: Path, *, refuse: bool) -> None:
        """``root`` holds the fake devices."""
        self.root, self.refuse = root, refuse
        self.calls: list[list[object]] = []

    def call_sync(self, *args: object) -> None:
        """Record the call; apply it."""
        name, path, interface, method, params = args[:5]
        subsystem, device, value = params.unpack()  # type: ignore[attr-defined]
        self.calls.append([name, path, interface, method, subsystem, device, value])
        if self.refuse:
            raise GLib.Error(DENIED)
        (self.root / device / "brightness").write_text(f"{value}\n", encoding="utf-8")


def run_backlight(case: Case) -> Case:
    """What the reference makes of a fake sysfs tree and logind."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for device, (now, top) in case["devices"].items():
            (root / device).mkdir()
            if now is not None:
                (root / device / "brightness").write_text(f"{now}\n", encoding="utf-8")
            if top is not None:
                (root / device / "max_brightness").write_text(f"{top}\n", encoding="utf-8")
        bus: Any = LogindBus(root, refuse=bool(case.get("refuse")))
        light = backlight.Backlight(
            str(case["subsystem"]),
            root,
            str(case["match"]),
            bus=bus,
            minimum=int(case["minimum"]),
        )
        device = light.device()
        found: Case = {"device": device.name if device else None}
        found["percent"] = light.percent()
        results = []
        for action in case["actions"]:
            bus.calls.clear()
            try:
                if action[0] == "step":
                    got: object = light.step(*action[1:])
                else:
                    light.set_percent(action[1])
                    got = None
                results.append({"result": got, "calls": bus.calls[:]})
            except SettingError as err:  # the temporary folder's name is not part of the answer
                results.append({"error": str(err).replace(str(root), "<root>"), "calls": bus.calls[:]})
        found["actions"] = results
        return found


BACKLIGHT_CASES: list[Case] = [
    {
        "subsystem": "backlight",
        "match": "",
        "minimum": 0,
        "devices": {"intel_backlight": (480, 960), "acpi_video0": (10, 100)},
        "actions": [["step", 1, 5, 2], ["step", -3, 5, 2], ["step", -100, 5, 2], ["step", 100, 5, 2], ["set", 50]],
    },
    {
        "subsystem": "leds",
        "match": "kbd_backlight",
        "minimum": 0,
        "devices": {"input3::capslock": (0, 1), "apple::kbd_backlight": (0, 255)},
        "actions": [["step", 1, 10, 0], ["step", 1, 10, 0], ["step", -5, 10, 0], ["set", 0], ["set", 101]],
    },
    {
        "subsystem": "backlight",
        "match": "",
        "minimum": 1,
        "devices": {"gmux_backlight": (3, 7)},
        "actions": [["step", -1, 5, 2], ["step", 1, 5, 2], ["set", 0], ["set", 0.5], ["set", 100]],
    },
    {"subsystem": "backlight", "match": "", "minimum": 0, "devices": {}, "actions": [["step", 1, 5, 2], ["set", 50]]},
    {
        "subsystem": "backlight",
        "match": "",
        "minimum": 0,
        "devices": {"broken": (None, 100), "zero": (5, 0)},
        "actions": [["step", 1, 5, 2]],
    },
    {
        "subsystem": "backlight",
        "match": "",
        "minimum": 0,
        "devices": {"intel_backlight": (480, 960)},
        "refuse": True,
        "actions": [["step", 1, 5, 2], ["set", 30]],
    },
]

STEPPED = [
    (now, top, steps, pct, low)
    for now, top in [(0, 255), (480, 960), (3, 7), (99, 100), (1, 1), (0, 10)]
    for steps in (-3, -1, 0, 1, 2, 50)
    for pct, low in [(5, 2), (10, 0), (1, 0), (34, 1)]
]


def make() -> Case:
    """Every case with the reference's answers."""
    return {
        "players": [{"case": c, "found": run_players(c)} for c in PLAYER_CASES],
        "changed": changed_cases(),
        "backlights": [{"case": c, "found": run_backlight(c)} for c in BACKLIGHT_CASES],
        "stepped": [[*s, backlight.stepped(*s)] for s in STEPPED],
    }


def main() -> int:
    """Write the cases (with ``--check``, compare with the file instead)."""
    text = json.dumps(make(), indent=1, ensure_ascii=False) + "\n"
    if "--check" in sys.argv:
        return 0 if OUT.read_text(encoding="utf-8") == text else 1
    OUT.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
