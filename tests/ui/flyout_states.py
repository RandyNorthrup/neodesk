"""The bar flyouts' looks: fixed states, and the photographing both sides share.

desktop-menus' flyouts (``flyout_reference.py``, for the goldens) and NeoDesk's (``flyout_look.py``, compared with
them) are shown with the same data: the rows, sliders and facts a flyout's own builder would make, written out here
so nothing is read from a device. Each side takes the table's columns from its own module (sound, wifi, bt and
battery); everything else comes from here. Both sides run in a headless Sway at 2x, through GTK's cairo renderer,
and are photographed the same way: once the flyout is up, an optional step (a row focused, a button clicked) is
done on its widgets, and the whole output is grabbed once two pictures in a row are the same.
"""

import datetime as dt
import json
import os
import subprocess
import sys
import traceback
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from gi.repository import Gtk

GOLDEN = Path(__file__).parents[1] / "golden" / "flyouts"
SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
GRIM = "/usr/bin/grim"
SCALE_2X = "output * scale 2 resolution 2560x1600"
BAR_WIDTH = 1280  # the bar spans the output (logical pixels)
# GTK's cairo renderer, as the OSD's look test uses: with the test's software GL every new kind of drawing first
# compiles shaders, for seconds on a loaded machine. Both sides are drawn by the same renderer.
RENDERER = {"GSK_RENDERER": "cairo"}
OPEN_SETTLE_MS = 1200  # after opening, before the step (the clock asks timedatectl in the background)
STEP_SETTLE_MS = 600  # after the step (the zone page slides in for 160 ms)
FRAME_MS = 250  # between pictures while waiting for two in a row to be the same
SHOTS_MAX = 40


@dataclass(frozen=True)
class Row:
    """A row: ``cells`` (or a single "label"), whether it can be chosen, whether it is the current choice."""

    cells: dict[str, str]
    chooses: bool = True
    active: bool = False
    meters: dict[str, int | None] = field(default_factory=dict)


@dataclass(frozen=True)
class Part:
    """A section: its heading, column headers and rows."""

    title: str
    headers: dict[str, str] | None
    rows: tuple[Row, ...]


@dataclass(frozen=True)
class MenuState:
    """A menu flyout as desktop-menus' ``show`` was called for it, plus the row given the keyboard (if any)."""

    name: str
    flyout: str  # whose columns: "sound", "network", "bluetooth" or "battery"
    title: str
    placeholder: str
    parts: tuple[Part, ...]
    item: tuple[int, int]  # the bar item's x and width
    controls: tuple[tuple[str, int], ...] = ()
    controls_title: str | None = None
    info: tuple[tuple[str, str], ...] = ()
    info_title: str | None = None
    searchable: bool = True
    focus_row: int | None = None


@dataclass(frozen=True)
class ClockState:
    """The clock flyout at a fixed moment, with timedated's answer, plus a button clicked once it is up (if any)."""

    name: str
    now: dt.datetime  # local time, as the flyout reads it
    zone: str  # zones without daylight saving, so every row reads the same on any day
    ntp: bool
    synced: bool
    can_ntp: bool
    item: tuple[int, int]
    click: str | None = None


NEXT_MONTH = "\u203a"  # the calendar's next-month button


def _local(day: dt.date, hour: int, minute: int, second: int) -> dt.datetime:
    """A local time, as the clock flyout reads the time (without a zone)."""
    return dt.datetime.combine(day, dt.time(hour, minute, second))


ZONES = ("Africa/Nairobi", "Asia/Kathmandu", "Asia/Kolkata", "Asia/Tokyo", "Etc/GMT+5", "UTC")
CLOCK_ITEM = (560, 150)


def _out(device: tuple[str, str, str], volume: int, status: str = "", *, active: bool = False) -> Row:
    kind, name, detail = device
    return Row(
        {"type": kind, "name": name, "detail": detail, "volume": f"{volume}%", "status": status},
        active=active,
        meters={"volume": volume},
    )


def _wifi(name: str, security: str, band: str, signal: int, *, active: bool = False) -> Row:
    cells = {"type": "Wi-Fi", "name": name, "detail": security, "band": band, "signal": f"{signal}%"}
    return Row(cells, active=active, meters={"signal": signal})


def _profile(kind: str, name: str, detail: str, *, connected: bool = False) -> Row:
    cells = {"type": kind, "name": name, "detail": detail, "band": "", "signal": "Connected" if connected else ""}
    return Row(cells, active=connected)


def _device(kind: str, name: str, battery: int | None, status: str, *, active: bool = False) -> Row:
    cells = {"type": kind, "name": name, "battery": f"{battery}%" if battery is not None else "", "status": status}
    return Row(cells, active=active, meters={"battery": battery})


def _label(text: str, *, chooses: bool = True) -> Row:
    return Row({"label": text}, chooses=chooses)


def _choice(name: str, detail: str, status: str = "", *, active: bool = False) -> Row:
    return Row({"name": name, "detail": detail, "status": status}, active=active)


OUT_HEADERS = {"type": "Type", "name": "Output", "detail": "Detail", "volume": "Volume", "status": ""}
IN_HEADERS = {"type": "Type", "name": "Input", "detail": "Detail", "volume": "Level", "status": ""}
NETWORK_HEADERS = {"type": "Type", "name": "Network", "detail": "Security", "band": "Band", "signal": "Signal"}
VPN_HEADERS = {"type": "Type", "name": "Profile", "detail": "Protocol", "band": "", "signal": "Status"}
WIRED_HEADERS = {"type": "Type", "name": "Profile", "detail": "", "band": "", "signal": "Status"}
BT_HEADERS = {"type": "Type", "name": "Device", "battery": "Battery", "status": "Status"}
BT_PLAIN = {"type": "Type", "name": "Device", "battery": "", "status": ""}

SOUND = MenuState(
    "sound",
    "sound",
    "Sound",
    "Search outputs & inputs",
    (
        Part(
            "OUTPUT",
            OUT_HEADERS,
            (
                _out(("Speakers", "MacBook speakers", ""), 40, active=True),
                _out(("Bluetooth", "Randy's WH-1000XM5 Wireless Noise Cancelling Headphones", "AAC"), 65),
                _out(("Headphone jack", "MacBook headphone jack", ""), 100),
            ),
        ),
        Part("INPUT", IN_HEADERS, (_out(("Microphone", "MacBook microphone", ""), 75, active=True),)),
        Part("ACTIONS", None, (_label("Mute output"), _label("Mute microphone"))),
    ),
    item=(1010, 70),
    controls=(("Output", 40), ("Microphone", 75)),
    controls_title="VOLUME",
)
SOUND_MUTED = MenuState(
    "sound-muted-no-input",
    "sound",
    "Sound",
    "Search outputs & inputs",
    (
        Part(
            "OUTPUT",
            OUT_HEADERS,
            (
                _out(("Speakers", "MacBook speakers", ""), 0, "Muted", active=True),
                _out(("USB", "Scarlett 2i2", ""), 55),
            ),
        ),
        Part("INPUT", None, (_label("No microphones found", chooses=False),)),
        Part("ACTIONS", None, (_label("Unmute output"),)),
    ),
    item=(1010, 70),
    controls=(("Output", 0),),
    controls_title="VOLUME",
)
NETWORK = MenuState(
    "network",
    "network",
    "Wi-Fi & VPN",
    "Search Wi-Fi & VPN",
    (
        Part(
            "WI-FI NETWORKS",
            NETWORK_HEADERS,
            (
                _wifi("Northrup Home", "WPA2", "5 GHz", 92, active=True),
                _wifi("Northrup Home 2.4", "WPA2", "2.4 GHz", 70),
                _wifi("Harbour Coffee Free Guest Wi-Fi Extended", "Open", "2.4 GHz", 38),
                _wifi("(hidden network)", "WPA3", "6 GHz", 12),
            ),
        ),
        Part(
            "VPN",
            VPN_HEADERS,
            (_profile("VPN", "Work VPN", "L2TP", connected=True), _profile("WireGuard", "Home tunnel", "WireGuard")),
        ),
        Part(
            "ACTIONS",
            None,
            (
                _label("Rescan Wi-Fi networks"),
                _label("Open Wi-Fi login page (hotel, airport, café)"),
                _label("Show current Wi-Fi password"),
                _label("Saved connections…"),
                _label("Network settings: edit, add or import VPN…"),
                _label("Forget a saved connection…"),
                _label("Turn Wi-Fi off"),
            ),
        ),
    ),
    item=(900, 110),
)
NETWORK_OFF = MenuState(
    "network-wifi-off-wired",
    "network",
    "Wi-Fi & VPN",
    "Search Wi-Fi & VPN",
    (
        Part("WI-FI NETWORKS", None, (_label("No networks found (Wi-Fi off or out of range)", chooses=False),)),
        Part("VPN", None, (_label("No VPN profiles yet: add or import one…"),)),
        Part("WIRED", WIRED_HEADERS, (_profile("Ethernet", "Wired connection 1", "", connected=True),)),
        Part(
            "ACTIONS",
            None,
            (
                _label("Turn Wi-Fi on"),
                _label("Open Wi-Fi login page (hotel, airport, café)"),
                _label("Saved connections…"),
                _label("Network settings: edit, add or import VPN…"),
                _label("Forget a saved connection…"),
            ),
        ),
    ),
    item=(900, 110),
    focus_row=4,
)
BLUETOOTH = MenuState(
    "bluetooth",
    "bluetooth",
    "Bluetooth",
    "Search Bluetooth devices",
    (
        Part(
            "MY DEVICES",
            BT_HEADERS,
            (
                _device("Headphones", "Randy's Headphones", 80, "Connected", active=True),
                _device("Mouse", "MX Master 3", None, "Not connected"),
            ),
        ),
        Part(
            "AVAILABLE DEVICES",
            BT_PLAIN,
            (
                _device("Speaker", "Desk Speaker", None, "Pair"),
                _device("Device", "JBL Flip 6 Portable Waterproof Speaker Two", None, "Pair"),
            ),
        ),
        Part(
            "ACTIONS",
            None,
            (_label("Turn Bluetooth off"), _label("Forget a device…"), _label("Bluetooth settings (bluetui)…")),
        ),
    ),
    item=(820, 70),
    focus_row=2,
)
BLUETOOTH_OFF = MenuState(
    "bluetooth-off",
    "bluetooth",
    "Bluetooth",
    "Search Bluetooth devices",
    (
        Part("MY DEVICES", None, (_label("No paired devices yet", chooses=False),)),
        Part("AVAILABLE DEVICES", None, (_label("Bluetooth is off", chooses=False),)),
        Part("ACTIONS", None, (_label("Turn Bluetooth on"), _label("Bluetooth settings (bluetui)…"))),
    ),
    item=(820, 70),
)
BLUETOOTH_FORGET = MenuState(
    "bluetooth-forget",
    "bluetooth",
    "Forget a device",
    "Search devices",
    (
        Part(
            "PAIRED DEVICES",
            BT_PLAIN,
            (
                _device("Mouse", "MX Master 3", None, "Forget"),
                _device("Headphones", "Randy's Headphones", None, "Forget"),
            ),
        ),
    ),
    item=(820, 70),
)
BATTERY = MenuState(
    "battery",
    "battery",
    "Power",
    "",
    (
        Part(
            "POWER MODE",
            None,
            (
                _choice("Power saver", "Longer battery life, slower"),
                _choice("Balanced", "Everyday use", active=True),
                _choice("Performance", "Fastest, uses more power"),
            ),
        ),
        Part(
            "KEEP AWAKE",
            None,
            (
                _choice("Off", "Sleeps as usual", active=True),
                _choice("For 1 hour", "No sleep or idle lock"),
                _choice("For 2 hours", "No sleep or idle lock"),
                _choice("Until I turn it off", "No sleep or idle lock"),
                _choice("Also with the lid closed", "Runs warm: not in a bag", "off"),
            ),
        ),
    ),
    item=(1180, 100),
    info=(
        ("Charge", "80%"),
        ("Status", "On battery, 3 h 12 min left"),
        ("Power draw", "9.4 W"),
        ("Health", "92% of original capacity, 312 cycles"),
    ),
    info_title="BATTERY",
    searchable=False,
)
BATTERY_AWAKE = MenuState(
    "battery-awake-no-profiles",
    "battery",
    "Power",
    "",
    (
        Part(
            "POWER MODE",
            None,
            (_label("Power modes unavailable (power-profiles-daemon is not running)", chooses=False),),
        ),
        Part(
            "KEEP AWAKE",
            None,
            (
                _choice("Off", "Sleeps as usual"),
                _choice("For 1 hour", "No sleep or idle lock"),
                _choice("For 2 hours", "No sleep or idle lock", "until 1:15 PM", active=True),
                _choice("Until I turn it off", "No sleep or idle lock"),
                _choice("Also with the lid closed", "Runs warm: not in a bag", "on", active=True),
            ),
        ),
    ),
    item=(1180, 100),
    info=(("Charge", "100%"), ("Status", "Plugged in, fully charged")),
    info_title="BATTERY",
    searchable=False,
)

CLOCK = ClockState("clock", _local(dt.date(2026, 11, 20), 9, 41, 7), "Asia/Kolkata", True, True, True, CLOCK_ITEM)
CLOCK_MANUAL = ClockState(  # two-digit hour, PM, automatic time off: the manual time row shows
    "clock-manual",
    _local(dt.date(2026, 2, 14), 12, 34, 56),
    "Asia/Tokyo",
    False,
    False,
    True,
    CLOCK_ITEM,
)
CLOCK_NEXT_MONTH = ClockState(  # the next month, so the Today button shows; still waiting for a time server
    "clock-next-month",
    _local(dt.date(2026, 11, 30), 21, 5, 59),
    "Asia/Kathmandu",
    True,
    False,
    True,
    CLOCK_ITEM,
    click=NEXT_MONTH,
)
CLOCK_NO_SYNC = ClockState(  # no time sync service: the switch is greyed out
    "clock-no-sync-service",
    _local(dt.date(2026, 7, 4), 0, 0, 0),
    "UTC",
    False,
    False,
    False,
    CLOCK_ITEM,
)
CLOCK_ZONES = ClockState(  # the time zone page, the current zone marked and selected
    "clock-zones",
    _local(dt.date(2026, 11, 20), 9, 41, 7),
    "Asia/Kolkata",
    True,
    True,
    True,
    CLOCK_ITEM,
    click="Change…",
)

type State = MenuState | ClockState
STATES: tuple[State, ...] = (
    SOUND,
    SOUND_MUTED,
    NETWORK,
    NETWORK_OFF,
    BLUETOOTH,
    BLUETOOTH_OFF,
    BLUETOOTH_FORGET,
    BATTERY,
    BATTERY_AWAKE,
    CLOCK,
    CLOCK_MANUAL,
    CLOCK_NEXT_MONTH,
    CLOCK_NO_SYNC,
    CLOCK_ZONES,
)


def placed_alike(state: State) -> bool:
    """Whether NeoDesk's flyout lands where the original's did (else only the flyouts themselves are compared).

    desktop-menus' clock measured its width for centring under the clock before timedatectl had answered, while the
    manual time row was still hidden; with automatic time off the row then appeared and the flyout grew to the
    right, off-centre. NeoDesk has timedated's answer when it opens and centres the flyout as it is shown.
    """
    return not (isinstance(state, ClockState) and not state.ntp)


def anchor_env(state: State) -> str:
    """desktop-menus' DROPDOWN_ANCHOR for the state's item: "x,width,bar_width", as NeoDesk's bar set it."""
    x, width = state.item
    return f"{x},{width},{BAR_WIDTH}"


def as_json(states: tuple[State, ...] = STATES) -> str:
    """The states as the native bar's look fixture reads them (crates/neodesk-bar/examples/look.rs)."""

    def menu(state: MenuState) -> dict[str, object]:
        return {
            "kind": "menu",
            "name": state.name,
            "flyout": state.flyout,
            "title": state.title,
            "placeholder": state.placeholder,
            "parts": [
                {
                    "title": part.title,
                    "headers": part.headers,
                    "rows": [
                        {"cells": row.cells, "chooses": row.chooses, "active": row.active, "meters": row.meters}
                        for row in part.rows
                    ],
                }
                for part in state.parts
            ],
            "item": list(state.item),
            "controls": [list(control) for control in state.controls],
            "controls_title": state.controls_title,
            "info": [list(fact) for fact in state.info],
            "info_title": state.info_title,
            "searchable": state.searchable,
            "focus_row": state.focus_row,
        }

    def clock(state: ClockState) -> dict[str, object]:
        return {
            "kind": "clock",
            "name": state.name,
            "now": state.now.isoformat(),
            "zone": state.zone,
            "ntp": state.ntp,
            "synced": state.synced,
            "can_ntp": state.can_ntp,
            "item": list(state.item),
            "click": state.click,
            "zones": list(ZONES),
        }

    return json.dumps([menu(s) if isinstance(s, MenuState) else clock(s) for s in states])


def timedatectl_show(state: ClockState) -> str:
    """What ``timedatectl show`` prints for the state."""
    yes = {True: "yes", False: "no"}
    return (
        f"Timezone={state.zone}\nNTP={yes[state.ntp]}\n"
        f"NTPSynchronized={yes[state.synced]}\nCanNTP={yes[state.can_ntp]}\n"
    )


# In the session ------------------------------------------------------------------------------------------------


def scale_2x() -> None:
    """The test's Sway at 2x (the owner's scale)."""
    socket = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("sway-ipc.*.sock"))
    subprocess.run([SWAYMSG, "-s", str(socket), SCALE_2X], check=True, capture_output=True)  # noqa: S603


def steady_caret() -> None:
    """No blinking text cursor: a picture would otherwise catch it on or off."""
    from gi.repository import Gtk  # noqa: PLC0415 - GTK is loaded by the caller, after its layer-shell preload

    settings = Gtk.Settings.get_default()
    assert settings is not None
    settings.set_property("gtk-cursor-blink", False)


def _popup() -> Gtk.Window:
    from gi.repository import Gtk  # noqa: PLC0415

    found = [
        w
        for w in Gtk.Window.list_toplevels()
        if isinstance(w, Gtk.Window) and w.has_css_class("dropdown") and w.get_visible()
    ]
    assert len(found) == 1, f"one flyout expected on screen, found {len(found)}"
    return found[0]


def _widgets(root: Gtk.Widget) -> list[Gtk.Widget]:
    out, child = [root], root.get_first_child()
    while child is not None:
        out += _widgets(child)
        child = child.get_next_sibling()
    return out


def do_step(state: State) -> None:
    """The state's step, on the flyout's own widgets (the same calls on either side)."""
    from gi.repository import Gtk  # noqa: PLC0415

    widgets = [w for w in _widgets(_popup()) if w.get_mapped()]
    if isinstance(state, MenuState) and state.focus_row is not None:
        listbox = next(w for w in widgets if isinstance(w, Gtk.ListBox))
        row = listbox.get_row_at_index(state.focus_row)
        assert row is not None
        listbox.select_row(row)
        row.grab_focus()
    elif isinstance(state, ClockState) and state.click is not None:
        button = next(w for w in widgets if isinstance(w, Gtk.Button) and w.get_label() == state.click)
        button.emit("clicked")


def _grab() -> bytes:
    return subprocess.run([GRIM, "-"], capture_output=True, check=True).stdout  # noqa: S603 - the test's own Sway


def photograph(state: State, out: Path, done: Callable[[], None]) -> None:
    """Once the flyout is up: do the step, wait for the picture to settle, save it as ``out``/<name>.png, ``done``."""
    from gi.repository import GLib  # noqa: PLC0415

    shots: list[bytes] = []

    def shoot() -> bool:
        shots.append(_grab())
        if len(shots) > 1 and shots[-1] == shots[-2]:
            (out / f"{state.name}.png").write_bytes(shots[-1])
            done()
            return False
        if len(shots) > SHOTS_MAX:
            _fail(f"{state.name} never settled")
        return True

    def watch() -> bool:
        GLib.timeout_add(FRAME_MS, _guarded(shoot))
        return False

    def stepped() -> bool:
        do_step(state)
        GLib.timeout_add(STEP_SETTLE_MS, watch)
        return False

    GLib.timeout_add(OPEN_SETTLE_MS, _guarded(stepped))


def _fail(message: str) -> None:
    print(message, file=sys.stderr, flush=True)
    os._exit(1)  # a GLib callback's exception would only be printed, and the flyout would wait for ever


def _guarded(step: Callable[[], bool]) -> Callable[[], bool]:
    def run() -> bool:
        try:
            return step()
        except Exception:  # noqa: BLE001 - reported, and the process ends with a failure
            _fail(traceback.format_exc())
            return False

    return run
