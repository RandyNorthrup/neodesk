# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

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
from dataclasses import dataclass, field
from pathlib import Path

GOLDEN = Path(__file__).parents[1] / "golden" / "flyouts"
# GTK's cairo renderer, as the OSD's look test uses: with the test's software GL every new kind of drawing first
# compiles shaders, for seconds on a loaded machine. Both sides are drawn by the same renderer.
RENDERER = {"GSK_RENDERER": "cairo"}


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


def _out(name: str, detail: str, volume: int, *, active: bool = False) -> Row:
    return Row(
        {"name": name, "detail": detail, "volume": f"{volume}%"},
        active=active,
        meters={"volume": volume},
    )


def _wifi(name: str, detail: str, signal: int, *, active: bool = False) -> Row:
    cells = {"name": name, "detail": detail, "signal": f"{signal}%"}
    return Row(cells, active=active, meters={"signal": signal})


def _profile(name: str, detail: str, *, connected: bool = False) -> Row:
    cells = {"name": name, "detail": detail, "signal": "Connected" if connected else ""}
    return Row(cells, active=connected)


def _device(name: str, battery: int | None, status: str, *, active: bool = False) -> Row:
    cells = {"name": name, "battery": f"{battery}%" if battery is not None else "", "status": status}
    return Row(cells, active=active, meters={"battery": battery})


def _label(text: str, *, chooses: bool = True) -> Row:
    return Row({"label": text}, chooses=chooses)


def _choice(name: str, detail: str, status: str = "", *, active: bool = False) -> Row:
    return Row({"name": name, "detail": detail, "status": status}, active=active)


SOUND = MenuState(
    "sound",
    "sound",
    "Sound",
    "Search outputs & inputs",
    (
        Part(
            "OUTPUT",
            None,
            (
                _out("MacBook speakers", "Speakers", 40, active=True),
                _out("Randy's WH-1000XM5 Wireless Noise Cancelling Headphones", "AAC", 65),
                _out("MacBook headphone jack", "Headphone jack", 100),
            ),
        ),
        Part("INPUT", None, (_out("MacBook microphone", "Microphone", 75, active=True),)),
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
            None,
            (
                _out("MacBook speakers", "Muted", 0, active=True),
                _out("Scarlett 2i2", "USB", 55),
            ),
        ),
        Part("INPUT", None, (_label("No microphones found", chooses=False),)),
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
            None,
            (
                _wifi("Northrup Home", "5 GHz \u00b7 WPA2", 92, active=True),
                _wifi("Northrup Home 2.4", "2.4 GHz \u00b7 WPA2", 70),
                _wifi("Harbour Coffee Free Guest Wi-Fi Extended", "2.4 GHz \u00b7 Open", 38),
                _wifi("(hidden network)", "6 GHz \u00b7 WPA3", 12),
            ),
        ),
        Part(
            "VPN",
            None,
            (_profile("Work VPN", "L2TP", connected=True), _profile("Home tunnel", "WireGuard")),
        ),
        Part(
            "ACTIONS",
            None,
            (
                _label("Rescan Wi-Fi networks"),
                _label("Connect to hidden network\u2026"),
                _label("Open Wi-Fi login page (hotel, airport, caf\u00e9)"),
                _label("Show current Wi-Fi password"),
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
        Part("VPN", None, (_label("No VPN profiles yet: add or import one\u2026"),)),
        Part("WIRED", None, (_profile("Wired connection 1", "Ethernet", connected=True),)),
        Part(
            "ACTIONS",
            None,
            (_label("Open Wi-Fi login page (hotel, airport, caf\u00e9)"),),
        ),
    ),
    item=(900, 110),
    focus_row=2,
)
BLUETOOTH = MenuState(
    "bluetooth",
    "bluetooth",
    "Bluetooth",
    "Search Bluetooth devices",
    (
        Part(
            "MY DEVICES",
            None,
            (
                _device("Randy's Headphones", 80, "Connected", active=True),
                _device("MX Master 3", None, "Not connected"),
            ),
        ),
        Part(
            "AVAILABLE DEVICES",
            None,
            (
                _device("Desk Speaker", None, "Pair"),
                _device("JBL Flip 6 Portable Waterproof Speaker Two", None, "Pair"),
            ),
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
            None,
            (
                _device("MX Master 3", None, "Forget"),
                _device("Randy's Headphones", None, "Forget"),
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
                _choice("Power saver", "Longer battery life"),
                _choice("Balanced", "Everyday use", active=True),
                _choice("Performance", "Maximum speed"),
            ),
        ),
        Part(
            "KEEP AWAKE",
            None,
            (
                _choice("Off", "Sleeps as usual", active=True),
                _choice("For 1 hour", "No sleep or lock"),
                _choice("For 2 hours", "No sleep or lock"),
                _choice("Until I turn it off", "No sleep or lock"),
                _choice("Also with the lid closed", "Runs warm", "off"),
            ),
        ),
        Part(
            "DISPLAY",
            None,
            # Matches frozen desktop-menus golden PNG (live bar UI in battery.rs uses US English "Standard color").
            (_choice("Night light", "Standard Colour", "off"),),
        ),
    ),
    item=(1180, 100),
    controls=(("Display", 70), ("Keyboard", 40)),
    controls_title="BRIGHTNESS",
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
                _choice("For 1 hour", "No sleep or lock"),
                _choice("For 2 hours", "No sleep or lock", "until 1:15 PM", active=True),
                _choice("Until I turn it off", "No sleep or lock"),
                _choice("Also with the lid closed", "Runs warm", "on", active=True),
            ),
        ),
        Part(
            "DISPLAY",
            None,
            (_choice("Night light", "Warm 4000 K", "on", active=True),),
        ),
    ),
    item=(1180, 100),
    info=(("Charge", "100%"), ("Status", "Plugged in, fully charged")),
    info_title="BATTERY",
    searchable=False,
)

CLOCK = ClockState("clock", _local(dt.date(2026, 11, 20), 9, 41, 7), "Asia/Kolkata", True, True, True, CLOCK_ITEM)
CLOCK_NEXT_MONTH = ClockState(  # the next month, so the Today button shows
    "clock-next-month",
    _local(dt.date(2026, 11, 30), 21, 5, 59),
    "Asia/Kathmandu",
    True,
    False,
    True,
    CLOCK_ITEM,
    click=NEXT_MONTH,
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
    CLOCK_NEXT_MONTH,
)


def placed_alike(state: State) -> bool:
    """Whether NeoDesk's flyout lands where the original's did (else only the flyouts themselves are compared).

    desktop-menus' clock measured its width for centring under the clock before timedatectl had answered, while the
    manual time row was still hidden; with automatic time off the row then appeared and the flyout grew to the
    right, off-centre. NeoDesk has timedated's answer when it opens and centres the flyout as it is shown.
    """
    return not (isinstance(state, ClockState) and not state.ntp)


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
