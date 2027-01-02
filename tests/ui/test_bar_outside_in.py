# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The bar's behaviour scenarios driven from outside, against the Python bar and the native bar alike.

The scenarios of bar_behaviour.py, bars_behaviour.py, tray_menu_behaviour.py, the flyout scripts, battery_follow.py
and flyouts_in_process.py, re-expressed without reaching into either implementation: each bar runs as its own process
(as neodesk-bar.service runs it) in a fresh headless Sway with a fake Hyprland and mocked services, is driven through
the pointer and the keyboard, and is read from the screen, its accessibility tree, the services and the commands it
runs. Each test runs the same steps against both implementations and expects the same results.
"""

import datetime as dt
import json
import shutil
import subprocess
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import gi
import pytest

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from tests.idle import require_idle  # noqa: E402
from tests.ui.bar_drive import (  # noqa: E402
    IMPLEMENTATIONS,
    TRAY_DEFAULT_ITEM_PATH,
    TRAY_ITEM,
    TRAY_WATCHER,
    TRAY_WATCHER_PATH,
    WIDTH,
    Drive,
    battery_text,
    clock_text,
    pause,
    running_bar,
    say,
    wait,
    workspaces_answers,
)
from tests.ui.harness import Session  # noqa: E402

ITEM_XML = """
<node>
  <interface name="org.kde.StatusNotifierItem">
    <method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <signal name="NewTitle"/>
  </interface>
  <interface name="com.canonical.dbusmenu">
    <method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
    <method name="GetLayout">
      <arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/>
      <arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/>
      <arg type="u" direction="in"/>
    </method>
  </interface>
</node>
"""

LAYOUT: tuple[int, dict[str, GLib.Variant], list[GLib.Variant]] = (
    0,
    {},
    [
        GLib.Variant("(ia{sv}av)", (1, {"label": GLib.Variant("s", "Open")}, [])),
        GLib.Variant("(ia{sv}av)", (2, {"type": GLib.Variant("s", "separator")}, [])),
        GLib.Variant(
            "(ia{sv}av)", (3, {"label": GLib.Variant("s", "Quit"), "enabled": GLib.Variant("b", value=False)}, [])
        ),
        GLib.Variant(
            "(ia{sv}av)", (4, {"label": GLib.Variant("s", "Hidden"), "visible": GLib.Variant("b", value=False)}, [])
        ),
        GLib.Variant(
            "(ia{sv}av)",
            (
                5,
                {"label": GLib.Variant("s", "More"), "children-display": GLib.Variant("s", "submenu")},
                [GLib.Variant("(ia{sv}av)", (6, {"label": GLib.Variant("s", "Settings")}, []))],
            ),
        ),
        GLib.Variant(
            "(ia{sv}av)",
            (
                7,
                {
                    "label": GLib.Variant("s", "Mute"),
                    "toggle-type": GLib.Variant("s", "checkmark"),
                    "toggle-state": GLib.Variant("i", 1),
                    "icon-name": GLib.Variant("s", "audio-volume-muted"),
                },
                [],
            ),
        ),
        GLib.Variant(
            "(ia{sv}av)",
            (
                8,
                {
                    "label": GLib.Variant("s", "Away"),
                    "toggle-type": GLib.Variant("s", "radio"),
                    "toggle-state": GLib.Variant("i", 0),
                },
                [],
            ),
        ),
    ],
)

pytestmark = pytest.mark.ui

ROOT = Path(__file__).parents[2]
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
PW_METADATA = shutil.which("pw-metadata") or "/usr/bin/pw-metadata"
PIPEWIRE_CONFIG = ROOT / "tests" / "fixtures" / "pipewire" / "null-sink.conf"
HOVER_EARLY_S = 0.3  # before GTK 3's 500 ms hover wait
HOVER_LATE_S = 0.9  # after it
BROWSE_S = 0.45  # browsing: the next tooltip shows after 60 ms, before the 500 ms hover wait
QUIET_S = 0.8  # longer than browsing lasts after a tooltip hides
BAR_HEIGHT = 30
TOOLTIP_GAP = 4  # GTK 3's anchor padding: the tooltip hangs 4 px under the bar
THUMBNAIL = (320, 200)
TOOLTIP_FRAME = 11  # the glass's 9 px padding and 1 px border on each side, and the thumbnail's own 1 px border
LONG_OUTPUT = (
    "A sound card whose description is far longer than seventy characters, "
    "so long that its tooltip wraps onto two lines"
)


def start_pipewire(session: Session) -> subprocess.Popen[bytes]:
    """A private PipeWire in the session's runtime folder (no device is opened); ended with the bar."""
    env = {"XDG_RUNTIME_DIR": str(session.runtime_dir), "PIPEWIRE_RUNTIME_DIR": str(session.runtime_dir)}
    # The second sink's description is the long one, for the tooltip that wraps.
    config = session.runtime_dir / "pipewire.conf"
    config.write_text(
        PIPEWIRE_CONFIG.read_text(encoding="utf-8").replace('"Second test sink"', f'"{LONG_OUTPUT}"'), encoding="utf-8"
    )
    daemon = subprocess.Popen(  # noqa: S603 - the system's pipewire with the test's config
        [PIPEWIRE, "-c", str(config)],
        env=env | {"PATH": "/usr/bin"},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + 5
    while not (session.runtime_dir / "pipewire-0").exists():
        assert time.monotonic() < deadline, "the test's PipeWire did not start"
        time.sleep(0.05)
    return daemon


def pipewire_tool(drive: Drive, *argv: str) -> str:
    env = {"XDG_RUNTIME_DIR": str(drive.session.runtime_dir), "PIPEWIRE_RUNTIME_DIR": str(drive.session.runtime_dir)}
    return subprocess.run(  # noqa: S603 - PipeWire's own tools against the test's PipeWire
        argv, env=env | {"PATH": "/usr/bin"}, capture_output=True, text=True, timeout=10, check=True
    ).stdout


def make_default(drive: Drive, sink: str) -> None:
    """Make ``sink`` the default output, as the session manager would."""
    pipewire_tool(
        drive, PW_METADATA, "-n", "default", "0", "default.audio.sink", json.dumps({"name": sink}), "Spa:String:JSON"
    )


def tooltip_box(drive: Drive) -> tuple[int, int, int, int] | None:
    """The tooltip (or preview) under the bar: its box on the output, or None."""
    return drive.shot().lit_box(BAR_HEIGHT + 1, 400)


@dataclass
class TrayApp:
    """An app with a tray item and its menu, on its own connection to the session bus."""

    bus: Gio.DBusConnection
    status: str = "Active"
    calls: list[str] = field(default_factory=list)

    def export(self) -> None:
        node = Gio.DBusNodeInfo.new_for_xml(ITEM_XML)
        self.bus.register_object(TRAY_DEFAULT_ITEM_PATH, node.interfaces[0], self._call, self._property, None)
        self.bus.register_object("/MenuBar", node.interfaces[1], self._call, None, None)

    def _call(self, *args: object) -> None:
        method, params, invocation = args[4], args[5], args[6]
        assert isinstance(params, GLib.Variant)
        assert isinstance(invocation, Gio.DBusMethodInvocation)
        self.calls.append(f"{method}{params.unpack()}")
        if method == "GetLayout":
            invocation.return_value(GLib.Variant("(u(ia{sv}av))", (1, LAYOUT)))
        elif method == "AboutToShow":
            invocation.return_value(GLib.Variant("(b)", (False,)))
        else:
            invocation.return_value(None)

    def _property(self, *args: object) -> GLib.Variant:
        values = {
            "Id": GLib.Variant("s", "chatmon"),
            "Title": GLib.Variant("s", "chatmon"),
            "Status": GLib.Variant("s", self.status),
            "IconName": GLib.Variant("s", ""),
            "IconPixmap": GLib.Variant("a(iiay)", [(32, 32, bytes([255, 0, 0, 255]) * 32 * 32)]),
            "Menu": GLib.Variant("o", "/MenuBar"),
            "ItemIsMenu": GLib.Variant("b", value=False),
            "ToolTip": GLib.Variant("(sa(iiay)ss)", ("", [], "Chat", "2 unread")),
        }
        return values[str(args[4])]

    def register(self) -> None:
        self.bus.call(
            TRAY_WATCHER,
            TRAY_WATCHER_PATH,
            TRAY_WATCHER,
            "RegisterStatusNotifierItem",
            GLib.Variant("(s)", (TRAY_DEFAULT_ITEM_PATH,)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
            None,
        )

    def set_status(self, status: str) -> None:
        self.status = status
        self.bus.emit_signal(None, TRAY_DEFAULT_ITEM_PATH, TRAY_ITEM, "NewStatus", GLib.Variant("(s)", (status,)))


def tray_icons(drive: Drive) -> list[dict[str, object]]:
    """The tray's icons on the bar."""
    return [n for n in drive.find("image") if n["window"] == 0]


def icon_box(drive: Drive) -> tuple[int, int, int, int]:
    """Where the tray icon's picture is on the bar (its pixmap is a blue square: ARGB 255, 0, 0, 255)."""
    shot = drive.shot()
    blue = [
        (x, y)
        for y in range(BAR_HEIGHT)
        for x in range(WIDTH // 2, WIDTH)
        if shot.pixel(x, y)[2] > 200 > shot.pixel(x, y)[0] + 100
    ]
    if not blue:
        return (0, 0, 0, 0)
    xs, ys = [x for x, _ in blue], [y for _, y in blue]
    return min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1


def icon_centre(drive: Drive) -> tuple[float, float]:
    x, y, width, height = icon_box(drive)
    return x + width / 2, y + height / 2


def session_connection(drive: Drive) -> Gio.DBusConnection:
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(drive.env["DBUS_SESSION_BUS_ADDRESS"], flags, None, None)


def centre(node: dict[str, int]) -> tuple[float, float]:
    return node["x"] + node["width"] / 2, node["y"] + node["height"] / 2


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_bar_behaves_as_waybar(implementation: str, tmp_path: Path) -> None:
    """bar_behaviour.py from outside: the bar's size and items, its click commands, previews, tray and tooltips."""
    require_idle("GTK 3's tooltip timings (the 500 ms hover wait, the 60 ms while browsing)")
    anchor_file, right_file = tmp_path / "anchor", tmp_path / "right-clicked"
    config = (
        f"clock_click = 'printf %s \"$DROPDOWN_ANCHOR\" > {anchor_file}'\n"
        f"bluetooth_right_click = 'touch {right_file}'\n"
    )
    results: list[str] = []
    with running_bar(implementation, tmp_path, config=config, pinned_tray=("chatmon",), before=start_pipewire) as drive:
        assert wait(lambda: drive.item("Vol 100%") is not None), drive.tree()
        work = json.loads(drive.sway("-t", "get_workspaces", "-r"))[0]["rect"]
        shot = drive.shot()
        say(
            results,
            "the bar spans the output, 30 px tall",
            shot.pixel(WIDTH - 2, 29) != (0, 0, 0) and shot.pixel(5, 30) == (0, 0, 0),
        )
        say(results, "the bar reserves its height", (work["y"], work["height"]) == (BAR_HEIGHT, 800 - BAR_HEIGHT))
        now = dt.datetime.now().astimezone()
        expected_battery = battery_text()
        shown = {n["name"] for n in drive.find("button") if n["window"] == 0}
        clocks = {clock_text(now), clock_text(now - dt.timedelta(minutes=1))}
        named = [drive.item(said) for said in ("BT Off", "Offline", "Vol 100%")]
        say(
            results,
            "the items say what Waybar said (the native bar's icons, in words)",
            bool(clocks & shown)
            and None not in named
            and (not expected_battery or drive.item(expected_battery) is not None),
        )
        one, two = drive.item("1"), drive.item("2")
        assert one is not None
        assert two is not None
        say(
            results, "the active workspace is highlighted", shot.pixel(two["x"] + 2, 15) != shot.pixel(one["x"] + 2, 15)
        )
        clock = next(
            n
            for n in drive.find("button")
            if n["window"] == 0 and n["name"] in clocks | {clock_text(dt.datetime.now().astimezone())}
        )
        drive.click(*centre(clock))
        assert wait(anchor_file.exists)
        x, width, bar_width = (int(v) for v in anchor_file.read_text(encoding="utf-8").split(","))
        say(results, "clicking the clock runs its command", True)
        say(
            results, "the command is told where the item is", abs(x + width / 2 - WIDTH / 2) <= 2 and bar_width == WIDTH
        )
        bluetooth = drive.item("BT")
        assert bluetooth is not None
        drive.click(*centre(bluetooth), button=3)
        say(results, "a right click runs the right-click command", wait(right_file.exists))
        drive.click(*centre(one))
        say(
            results,
            "clicking a workspace button shows that workspace",
            wait(lambda: "dispatch hl.dsp.focus({ workspace = 1 })" in drive.hyprland.requests),
        )
        # The preview, as GTK 3's tooltip
        drive.pointer(400, 15)
        pause(QUIET_S)
        captures = drive.hyprland.requests.count("j/clients")
        drive.pointer(one["x"] + 4, 15)
        pause(HOVER_EARLY_S)
        say(results, "no preview before the hover wait", tooltip_box(drive) is None)
        drive.pointer(one["x"] + 6, 15)  # moving restarts the wait, as in GTK 3
        pause(HOVER_EARLY_S)
        say(results, "moving on the button restarts the wait", tooltip_box(drive) is None)
        assert wait(lambda: tooltip_box(drive) is not None, 3)
        box = tooltip_box(drive)
        assert box is not None
        say(results, "the preview shows after resting on the button", True)
        size = (box[2] - 2 * TOOLTIP_FRAME, box[3] - 2 * TOOLTIP_FRAME)
        say(results, "the preview is the thumbnail at 320 px", size == THUMBNAIL)
        say(
            results,
            "hovering refreshes the picture",
            wait(lambda: drive.hyprland.requests.count("j/clients") > captures),
        )
        say(results, "it hangs 4 px under its workspace button", box[:2] == (one["x"], BAR_HEIGHT + TOOLTIP_GAP))
        drive.pointer(400, 15)
        say(results, "leaving the button hides it", wait(lambda: tooltip_box(drive) is None, 2))
        drive.pointer(two["x"] + 4, 15)
        say(
            results,
            "the next button's preview shows at once while browsing",
            wait(lambda: tooltip_box(drive) is not None, BROWSE_S),
        )
        box2 = tooltip_box(drive)
        assert box2 is not None
        say(
            results,
            "workspace 2's preview opens directly under workspace 2 at full thumbnail size",
            box2[:2] == (two["x"], BAR_HEIGHT + TOOLTIP_GAP)
            and (box2[2] - 2 * TOOLTIP_FRAME, box2[3] - 2 * TOOLTIP_FRAME) == THUMBNAIL,
        )
        drive.click(two["x"] + 4, 15)
        say(results, "a click hides the preview", wait(lambda: tooltip_box(drive) is None, 2))
        drive.hyprland.answers.update(workspaces_answers("HEADLESS-1", (1, 2, 3), 3))
        drive.hyprland.send("workspace>>3")
        say(results, "new workspaces get buttons", wait(lambda: drive.item("3") is not None))
        pause(0.8)
        say(
            results,
            "the preview stays hidden while the pointer rests on the clicked button",
            tooltip_box(drive) is None,
        )
        # The tray
        say(results, "an empty tray takes no room", not [n for n in drive.find("image") if n["window"] == 0])
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()
        say(results, "a tray item shows its icon", wait(lambda: tray_icons(drive)))
        red = icon_box(drive)[2:]
        say(results, "at Waybar's 16 px", [n["width"] for n in tray_icons(drive)] == [16] and red == (16, 16))
        app.set_status("Passive")
        say(results, "a passive item is hidden", wait(lambda: not tray_icons(drive)))
        # The items' tooltips
        drive.pointer(400, 15)
        pause(QUIET_S)
        network = drive.item("Offline")
        assert network is not None
        pointer = network["x"] + 2  # in the item's padding, far left of its centre
        drive.pointer(pointer, 15)
        pause(HOVER_EARLY_S)
        say(results, "no item tooltip before the hover wait", tooltip_box(drive) is None)
        assert wait(lambda: tooltip_box(drive) is not None, 3)
        box = tooltip_box(drive)
        assert box is not None
        labels = [n["name"] for n in drive.find("label") if n["window"] != 0]
        say(results, "resting on the network item shows its text, as Waybar did", "Offline" in labels)
        anchor_left, anchor_width = network["x"] - 4, network["width"] + 8
        middle = anchor_left + anchor_width // 2
        expected = middle + min(0, pointer - middle + 32) - box[2] // 2
        say(
            results,
            "it hangs 4 px under the bar, within 32 px of the pointer",
            box[:2] == (expected, BAR_HEIGHT + TOOLTIP_GAP),
        )
        drive.pointer(network["x"] + 30, 16)
        pause(0.2)
        say(results, "moving on the item keeps it", tooltip_box(drive) is not None)
        drive.pointer(400, 15)
        say(results, "leaving the item hides it", wait(lambda: tooltip_box(drive) is None, 2))
        volume = drive.item("Vol")
        assert volume is not None
        drive.pointer(volume["x"] + 10, 15)
        say(
            results,
            "the next item's tooltip shows at once while browsing",
            wait(lambda: "Test sink" in [n["name"] for n in drive.find("label") if n["window"] != 0], BROWSE_S),
        )
        one_line = tooltip_box(drive)
        make_default(drive, "test-sink-2")  # its description is the long one
        say(results, "a tooltip that is up follows its item's state", wait(lambda: tooltip_box(drive) != one_line))
        wrapped = tooltip_box(drive)
        say(
            results,
            "a long text wraps at GTK 3's 70 characters",
            wrapped is not None and one_line is not None and wrapped[3] > one_line[3] and wrapped[2] < WIDTH // 2,
        )
        drive.click(volume["x"] + 10, 15, button=2)  # a middle click: no command, no flyout
        say(results, "a click hides the tooltip", wait(lambda: tooltip_box(drive) is None, 2))
        drive.pointer(400, 15)
        pause(QUIET_S)
        clock = next(
            n
            for n in drive.find("button")
            if n["window"] == 0
            and n["name"]
            in {
                clock_text(dt.datetime.now().astimezone()),
                clock_text(dt.datetime.now().astimezone() - dt.timedelta(minutes=1)),
            }
        )
        drive.pointer(clock["x"] + 5, 15)
        pause(HOVER_LATE_S)
        say(results, "the clock has no tooltip, as in Waybar", tooltip_box(drive) is None)
        bluetooth = drive.item("BT")
        assert bluetooth is not None
        drive.pointer(bluetooth["x"] + 5, 15)
        pause(HOVER_LATE_S)
        # Waybar's Bluetooth item had none; the native bar's icon tells its state there (docs/native/bar-icons.md)
        tells = implementation == "native"
        say(
            results,
            "Bluetooth's tooltip is Waybar's, or the native icon's state",
            (tooltip_box(drive) is not None) == tells,
        )
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


BLUE_FLOOR, BLUE_MARGIN = 60, 75  # GTK Adwaita blue (#3584e4, B-R=175) dominates; Slate (#8a9db6) is only B-R=44
FLYOUT_TOP = BAR_HEIGHT
EDGE_GAP = 8
# GTK 4 places the panel's descendants inside its border and padding (frame.py PANEL_GLASS: a 1 px side border,
# padding 16 18, no top border) but reports their extents from the panel's content box.
PANEL_INSET_X, PANEL_INSET_Y = 1 + 18, 16
MENU_PADDING = 4
MENU_BORDER = 1
MENU_HEIGHT = 140  # the test's menu: GTK 3's 139 px and the border's top row
MENU_ITEM = 26
MENU_BACKGROUND, MENU_SEPARATOR, MENU_SELECTED = (22, 27, 34), (51, 60, 71), (74, 86, 101)
COLOUR_NOISE = 6
HEIGHT = 800
SETTLE_S = 0.5


def blue_pixels(drive: Drive) -> int:
    shot = drive.shot()
    return sum(
        1
        for y in range(shot.height)
        for x in range(shot.width)
        if (p := shot.pixel(x, y))[2] > max(p[0], BLUE_FLOOR) + BLUE_MARGIN
    )


def near(a: tuple[int, int, int], b: tuple[int, int, int]) -> bool:
    return max(abs(x - y) for x, y in zip(a, b, strict=True)) <= COLOUR_NOISE


def flyout_box(drive: Drive) -> tuple[int, int, int, int] | None:
    """The open flyout's panel on the output (it hangs from the bar: a tooltip keeps a gap), or None."""
    shot = drive.shot()
    if not any(shot.pixels[FLYOUT_TOP * shot.width * 3 : (FLYOUT_TOP + 1) * shot.width * 3]):
        return None
    # Stop at the first blank row below the panel so bottom surfaces (e.g. the dock orb) are not unioned into box[0].
    bottom = FLYOUT_TOP + 1
    while bottom < HEIGHT and any(shot.pixels[bottom * shot.width * 3 : (bottom + 1) * shot.width * 3]):
        bottom += 1
    return shot.lit_box(FLYOUT_TOP, bottom)


def stays_open(drive: Drive) -> bool:
    """Whether the open flyout is still open once what just happened has settled."""
    pause(SETTLE_S)
    return flyout_box(drive) is not None


def flyout_nodes(drive: Drive, role: str) -> list[dict[str, Any]]:
    """The open flyout's (or menu's) nodes with ``role``: every window but the bar's."""
    return [n for n in drive.find(role) if n["window"] != 0]


def rows(drive: Drive) -> list[str]:
    return [str(n["name"]) for n in flyout_nodes(drive, "list item")]


def in_flyout(drive: Drive, node: dict[str, Any], across: float = 0.5) -> tuple[float, float]:
    """Where on the output a point ``across`` a flyout node's width (at its middle height) is."""
    box = flyout_box(drive)
    assert box is not None
    x = box[0] + PANEL_INSET_X + node["x"] + node["width"] * across
    return x, FLYOUT_TOP + PANEL_INSET_Y + node["y"] + node["height"] / 2


def click_in_flyout(drive: Drive, node: dict[str, Any]) -> None:
    drive.click(*in_flyout(drive, node))


def open_item(drive: Drive, prefix: str) -> dict[str, Any]:
    """Click the bar item that starts with ``prefix``; its node."""
    item = drive.item(prefix)
    assert item is not None, f"no bar item {prefix!r}"
    drive.click(*centre(item))
    return item


def metadata(drive: Drive, key: str) -> str:
    listed = pipewire_tool(drive, PW_METADATA, "-n", "default")
    return next((line for line in listed.splitlines() if f"key:'{key}'" in line), "")


def marked(drive: Drive, name: str) -> bool:
    """Whether the flyout's row for ``name`` carries the current one's check mark."""
    return any(
        mark["y"] == row["y"]
        for mark in flyout_nodes(drive, "label")
        if mark["name"] == "\u2713"
        for row in flyout_nodes(drive, "list item")
        if name in str(row["name"])
    )


def bars(drive: Drive) -> list[dict[str, Any]]:
    return [n for n in drive.find("frame") if n["name"] == "Bar"]


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_sound_flyout(implementation: str, tmp_path: Path) -> None:
    """sound_behaviour.py from outside: the volume item's flyout against a private PipeWire."""
    results: list[str] = []
    configured = tmp_path / "volume-clicked"
    with running_bar(implementation, tmp_path, before=start_pipewire) as drive:
        assert wait(lambda: drive.item("Vol 100%") is not None)
        item = open_item(drive, "Vol")
        assert wait(lambda: flyout_box(drive) is not None and "Test sink" in " ".join(rows(drive)))
        box = flyout_box(drive)
        assert box is not None
        expected_left = max(EDGE_GAP, min(item["x"], WIDTH - box[2] - EDGE_GAP))
        say(results, "the flyout opens under its item", box[0] == expected_left)
        listed = rows(drive)
        say(
            results,
            "outputs and inputs are listed without redundant mute action rows",
            any("Test sink" in r for r in listed)
            and any("Test microphone" in r for r in listed)
            and "Mute output" not in listed
            and "Mute microphone" not in listed,
        )
        selected = [str(n["name"]) for n in flyout_nodes(drive, "list item") if n["selected"]]
        say(results, "it starts on the current output", any("Test sink" in s for s in selected))
        sliders = sorted(str(n["name"]) for n in flyout_nodes(drive, "slider"))
        say(results, "the sliders show the defaults' volumes", sliders == ["Microphone", "Output"])
        say(results, "nothing in it is GTK's blue: sliders, focus and selection use the theme", blue_pixels(drive) == 0)
        drive.type_text("mic")
        filtered = lambda: rows(drive) and all("mic" in r.lower() for r in rows(drive))  # noqa: E731
        say(results, "typing filters the rows", wait(filtered))
        drive.keys("BackSpace", "BackSpace", "BackSpace")
        assert wait(lambda: any(LONG_OUTPUT[:12] in r for r in rows(drive)))  # the second sink
        drive.pointer(*in_flyout(drive, flyout_nodes(drive, "entry")[0]))  # the pointer comes into the flyout
        say(results, "the pointer coming in leaves it open", stays_open(drive))
        heading = next(n for n in flyout_nodes(drive, "label") if n["name"] == "Sound")
        drive.click(*in_flyout(drive, heading))
        say(results, "a click on its heading leaves it open", stays_open(drive))
        second = next(n for n in flyout_nodes(drive, "list item") if LONG_OUTPUT[:12] in str(n["name"]))
        click_in_flyout(drive, second)
        say(results, "choosing a row closes the flyout", wait(lambda: flyout_box(drive) is None))
        chosen = lambda: '"test-sink-2"' in metadata(drive, "default.configured.audio.sink")  # noqa: E731
        say(results, "and makes that output the default", wait(chosen))
        make_default(drive, "test-sink-2")  # the session manager follows the choice (the test has none)
        assert wait(lambda: drive.item("Vol 100%") is not None)
        open_item(drive, "Vol")
        assert wait(lambda: flyout_nodes(drive, "slider"))
        slider = next(n for n in flyout_nodes(drive, "slider") if n["name"] == "Output")
        path = [in_flyout(drive, slider, across) for across in (0.9, 0.7, 0.5, 0.3)]
        drive.pointer(*path[0])
        drive.press(1)
        for x, y in path[1:]:
            drive.pointer(x, y)
        lowered = lambda: drive.item("Vol 100%") is None and drive.item("Vol ") is not None  # noqa: E731
        say(results, "dragging the output slider sets its volume", wait(lowered))
        say(results, "at once, while it is held, with the flyout open", flyout_box(drive) is not None)
        drive.release(1)
        say(results, "letting go leaves the flyout open", stays_open(drive))
        say(
            results,
            "the sound flyout has mute icon buttons and a Settings gear",
            any(n["name"] == "Open Sound settings" for n in flyout_nodes(drive, "button"))
            and any(n["name"] == "Mute Output" for n in flyout_nodes(drive, "button"))
            and any(n["name"] == "Mute Microphone" for n in flyout_nodes(drive, "button")),
        )

        def output_pct() -> str:
            out_slider = next(n for n in flyout_nodes(drive, "slider") if n["name"] == "Output")
            return next(
                str(n["name"])
                for n in flyout_nodes(drive, "label")
                if str(n["name"]).endswith("%") and abs(n["y"] - out_slider["y"]) < 12
            )

        before_mute = output_pct()
        mute_btn = next(n for n in flyout_nodes(drive, "button") if n["name"] == "Mute Output")
        mute_pos = in_flyout(drive, mute_btn)
        drive.click(*mute_pos)
        muted_snapped = lambda: (  # noqa: E731
            any(n["name"] == "Unmute Output" for n in flyout_nodes(drive, "button"))
            and output_pct() == "0%"
            and (vol := drive.item("Vol ")) is not None
            and "muted" in str(vol["name"]).lower()
        )
        say(results, "clicking the output mute icon mutes and snaps the slider to 0", wait(muted_snapped))
        drive.click(*mute_pos)
        restored = lambda: (  # noqa: E731
            any(n["name"] == "Mute Output" for n in flyout_nodes(drive, "button"))
            and output_pct() == before_mute
            and (vol := drive.item("Vol ")) is not None
            and "muted" not in str(vol["name"]).lower()
        )
        say(results, "clicking it again unmutes and snaps the slider back to its prior level", wait(restored))
        make_default(drive, "test-sink")  # changed elsewhere (another program, the volume keys)
        say(results, "an open flyout follows changes made elsewhere", wait(lambda: marked(drive, "Test sink")))
        drive.keys("Escape")
        say(results, "Esc closes it", wait(lambda: flyout_box(drive) is None))
        open_item(drive, "Vol")
        assert wait(lambda: flyout_box(drive) is not None)
        drive.click(300, 500)
        say(results, "a click anywhere else closes it", wait(lambda: flyout_box(drive) is None))
        say(results, "the volume item opens the built-in flyout", not drive.started())
        battery = battery_text()
        if battery:  # the machine has a battery: its item shows
            open_item(drive, battery.split()[0])
            titled = lambda: "Power" in [n["name"] for n in flyout_nodes(drive, "label")]  # noqa: E731
            say(results, "the battery item opens the built-in power flyout", wait(titled))
            drive.keys("Escape")
            assert wait(lambda: flyout_box(drive) is None)
        config = drive.home / ".config" / "neodesk" / "config.toml"
        config.write_text(f"[bar]\nenabled = true\nvolume_click = 'touch {configured}'\n", encoding="utf-8")
        pause(0.5)
        open_item(drive, "Vol")
        say(results, "new settings apply to the bar at once", wait(configured.exists))
        say(results, "a configured command takes its place", flyout_box(drive) is None)
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_bars_follow_monitors_and_sources(implementation: str, tmp_path: Path) -> None:
    """bars_behaviour.py from outside: a bar per monitor, the workspace highlight, and a tray item's menu."""
    results: list[str] = []
    with running_bar(implementation, tmp_path, pinned_tray=("chatmon",)) as drive:
        say(results, "one bar per monitor", wait(lambda: len(bars(drive)) == 1))
        offline = lambda: drive.item("BT Off") is not None and drive.item("Offline") is not None  # noqa: E731
        say(results, "without Bluetooth or NetworkManager the items say so", wait(offline))
        one, two = drive.item("1"), drive.item("2")
        assert one is not None
        assert two is not None
        before = drive.shot()
        active, idle = before.pixel(two["x"] + 2, 15), before.pixel(one["x"] + 2, 15)
        drive.hyprland.answers.update(workspaces_answers("HEADLESS-1", (1, 2), 1))
        drive.hyprland.send("workspace>>1")
        moved = lambda: drive.shot().pixel(one["x"] + 2, 15) != idle  # noqa: E731
        say(results, "a workspace switch moves the highlight", wait(moved) and active != idle)
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()
        say(results, "a registered tray item appears on the bar", wait(lambda: tray_icons(drive)))
        icon_x, icon_y = icon_centre(drive)
        drive.click(icon_x, icon_y, button=3)
        say(results, "a right click opens the item's menu under it", wait(lambda: drive.find("menu item")))
        say(results, "the app was told the menu is about to show", wait(lambda: "AboutToShow(0,)" in app.calls))
        items = drive.find("menu item")
        say(results, "its items are GTK 3's 26 px", {n["height"] for n in items} == {MENU_ITEM})
        assert wait(lambda: drive.shot().lit_box(BAR_HEIGHT, HEIGHT) is not None), "the menu is never drawn"
        shot = drive.shot()
        below = shot.lit_box(BAR_HEIGHT, HEIGHT)  # the menu hangs from the pointer, over the bar: its part below
        assert below is not None
        left, right, top = below[0], below[0] + below[2], below[1] + below[3] - MENU_HEIGHT
        middle = (left + right) // 2
        say(results, "it hangs from the pointer", top == round(icon_y))
        say(
            results,
            "opens on-screen beside the pointer",
            (right <= icon_x + 1) if icon_x + MENU_WIDTH > WIDTH else (left >= icon_x - 2 and right <= WIDTH),
        )
        say(
            results, "the menu is drawn in GTK 3's RoseGold colours", near(shot.pixel(middle, top + 3), MENU_BACKGROUND)
        )
        separator = top + MENU_BORDER + MENU_PADDING + MENU_ITEM  # after the first item
        say(results, "with its rose separator", near(shot.pixel(middle, separator), MENU_SEPARATOR))
        first_row = (middle, top + MENU_BORDER + MENU_PADDING + MENU_ITEM // 2)
        drive.pointer(*first_row)
        selected = lambda: near(drive.shot().pixel(left + 6, first_row[1]), MENU_SELECTED)  # noqa: E731
        say(results, "the selected item has GTK 3's rose highlight", wait(selected))
        drive.click(*first_row)
        told = lambda: any(c.startswith("Event(1, 'clicked'") for c in app.calls)  # noqa: E731
        say(results, "choosing a menu entry tells the app", wait(told))
        say(results, "and closes the menu", wait(lambda: not drive.find("menu item")))
        drive.sway("create_output")
        drive.layout = (2 * WIDTH, 800)
        say(results, "a new monitor gets its own bar, named for its output", wait(lambda: len(bars(drive)) == 2))
        drive.sway("output", "HEADLESS-2", "unplug")
        drive.layout = (WIDTH, 800)
        say(results, "an unplugged monitor's bar goes", wait(lambda: len(bars(drive)) == 1))
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# The tray menu, from outside (tray_menu_behaviour.py) ----------------------------------------------------------------

MENU_ITEM_TOPS = [4, 31, 57, 83, 109]  # GTK 3's, read from Waybar's menu for this layout: Open | Quit, More, Mute, Away
MENU_ROLES = {"menu item", "check menu item", "radio menu item"}
SUBMENU_WAIT_S = 0.6  # past GTK 3's 225 ms submenu delay
MENU_WIDTH = 121  # the menu's lit width below the bar, as GTK 3 drew it for this layout
MENU_NAMES = ["Open", "Quit", "More", "Mute", "Away"]  # the hidden item left out


def menu_box(drive: Drive) -> tuple[int, int, int]:
    """The open menu's left and right edges and top (it hangs from the pointer, over the bar)."""
    below = drive.shot().lit_box(BAR_HEIGHT, HEIGHT)
    assert below is not None
    return below[0], below[0] + below[2], below[1] + below[3] - MENU_HEIGHT


def row_y(top: int, index: int) -> int:
    return top + MENU_BORDER + MENU_ITEM_TOPS[index] + MENU_ITEM // 2


def highlighted(drive: Drive, left: int, top: int) -> list[int]:
    """Which of the menu's rows carry the selection's highlight."""
    shot = drive.shot()
    return [i for i in range(len(MENU_ITEM_TOPS)) if near(shot.pixel(left + 6, row_y(top, i)), MENU_SELECTED)]


def menu_names(drive: Drive) -> list[str]:
    return [str(n["name"]) for n in drive.tree() if n.get("role") in MENU_ROLES and n.get("showing")]


def clicked(app: TrayApp) -> list[str]:
    """The menu entries the app was told were chosen."""
    return [c for c in app.calls if "'clicked'" in c]


def open_menu(drive: Drive) -> tuple[float, float]:
    """Rest on the tray icon (so its hover pin appears), then right-click its center (#270)."""
    assert wait(lambda: icon_box(drive)[2] > 0)
    icon_x, icon_y = icon_centre(drive)
    drive.pointer(icon_x, icon_y)
    pause(0.3)
    drive.click(icon_x, icon_y, button=3)
    assert wait(lambda: bool(menu_names(drive)) and drive.shot().lit_box(BAR_HEIGHT, HEIGHT) is not None)
    return icon_x, icon_y


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_tray_menu(implementation: str, tmp_path: Path) -> None:
    """tray_menu_behaviour.py from outside, with the pointer: its geometry, roles, hovering and choosing.

    Its keyboard is covered by tray_menu_behaviour.py and its native counterpart (test_bar.py): in Sway the popup of a
    bar that takes no keyboard never gets the keyboard, so keys cannot reach it from outside here.
    """
    results: list[str] = []
    with running_bar(implementation, tmp_path, pinned_tray=("chatmon",)) as drive:
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()
        open_menu(drive)
        left, right, top = menu_box(drive)
        say(results, "the menu is GTK 3's size for this layout", right - left == MENU_WIDTH)
        say(
            results,
            "its items are the layout's, the hidden one left out",
            wait(lambda: menu_names(drive) == MENU_NAMES),
        )
        roles = {str(n["name"]): n for n in drive.tree() if n.get("role") in MENU_ROLES}
        mute, away = roles["Mute"], roles["Away"]
        say(results, "a check item is a checkbox menu item for screen readers", mute["role"] == "check menu item")
        say(results, "and says it is checked", bool(mute["checked"]))
        say(results, "a radio item is a radio menu item", away["role"] == "radio menu item" and not away["checked"])
        say(results, "nothing is selected when the menu opens", highlighted(drive, left, top) == [])
        drive.pointer(left + 30, row_y(top, 0))
        say(results, "the pointer over an item selects it", wait(lambda: highlighted(drive, left, top) == [0]))
        drive.pointer(left + 30, row_y(top, 1))
        nothing = lambda: highlighted(drive, left, top) == []  # noqa: E731
        say(results, "a disabled item under the pointer selects nothing", wait(nothing))
        drive.click(left + 30, row_y(top, 1))
        pause(SUBMENU_WAIT_S)
        say(results, "a disabled item cannot be chosen", clicked(app) == [] and menu_names(drive) != [])
        drive.pointer(left + 30, row_y(top, 2))
        say(
            results,
            "resting on an item with a submenu opens it after GTK 3's delay",
            wait(lambda: "Settings" in menu_names(drive)),
        )
        say(results, "and the app is told it opened", wait(lambda: "Event(5, 'opened', 0, 0)" in app.calls))
        say(results, "its item stays selected in the menu", wait(lambda: highlighted(drive, left, top) == [2]))
        drive.pointer(left + 30, top + MENU_BORDER + MENU_PADDING + MENU_ITEM)  # the separator
        gone = lambda: "Settings" not in menu_names(drive) and highlighted(drive, left, top) == []  # noqa: E731
        say(results, "moving onto a separator closes the submenu and selects nothing", wait(gone))
        say(results, "and the app is told it closed", wait(lambda: "Event(5, 'closed', 0, 0)" in app.calls))
        drive.click(left + 30, row_y(top, 0))
        say(
            results,
            "choosing an item tells the app",
            wait(lambda: any(c.startswith("Event(1, 'clicked'") for c in clicked(app))),
        )
        say(results, "and choosing closes the menu", wait(lambda: not menu_names(drive)))
        open_menu(drive)
        drive.click(300, 500)
        say(
            results,
            "a click elsewhere closes it without choosing",
            wait(lambda: not menu_names(drive)) and len(clicked(app)) == 1,
        )
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# Pictures: the menu and the tooltips, the same for both bars ---------------------------------------------------------


def crop(drive: Drive, box: tuple[int, int, int, int]) -> bytes:
    shot = drive.shot()
    x, y, width, height = box
    return b"".join(
        shot.pixels[((row * shot.width) + x) * 3 : ((row * shot.width) + x + width) * 3] for row in range(y, y + height)
    )


def pictures(implementation: str, tmp_path: Path) -> dict[str, bytes]:
    """The tray menu (plain, with its submenu), a text tooltip and a workspace preview, as each bar draws them."""
    seen: dict[str, bytes] = {}
    tmp_path.mkdir(parents=True)
    # below the bar: its items are the native bar's icons, the Python bar's text (both right-aligned, the tray last)
    right_side = (WIDTH - 400, BAR_HEIGHT, 400, 290)
    with running_bar(implementation, tmp_path, pinned_tray=("chatmon",)) as drive:
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()
        open_menu(drive)
        pause(QUIET_S)
        seen["menu"] = crop(drive, right_side)
        left, _right, top = menu_box(drive)
        drive.pointer(left + 30, row_y(top, 2))
        assert wait(lambda: "Settings" in menu_names(drive))
        pause(QUIET_S)
        seen["menu with its submenu, its item selected"] = crop(drive, right_side)
        drive.click(300, 500)
        assert wait(lambda: not menu_names(drive))
        drive.pointer(*icon_centre(drive))
        assert wait(lambda: tooltip_box(drive) is not None)
        pause(QUIET_S)
        seen["text tooltip"] = crop(drive, (WIDTH - 500, BAR_HEIGHT, 500, 90))
        drive.pointer(WIDTH // 2, 400)
        assert wait(lambda: tooltip_box(drive) is None)
        pause(QUIET_S)
        one = drive.item("1")
        assert one is not None
        drive.pointer(*centre(one))
        assert wait(lambda: tooltip_box(drive) is not None)
        pause(QUIET_S)
        seen["workspace preview"] = crop(drive, (0, BAR_HEIGHT, 480, 270))
    return seen


def test_the_menus_and_tooltips_render(tmp_path: Path) -> None:
    """The native bar draws the tray menu, its submenu, a tooltip and a workspace preview."""
    native = pictures("native", tmp_path / "native")
    assert all(len(set(pixels)) > 1 for pixels in native.values()), "every popup drew onto the output"
    assert native["menu"] != native["menu with its submenu, its item selected"], "the submenu changed what is drawn"


ARROW_THEME = """[Icon Theme]
Name=Arrows
Inherits=hicolor
Directories=scalable/actions

[scalable/actions]
Size=16
MinSize=8
MaxSize=512
Type=Scalable
Context=Actions
"""
ARROW_SVG = (
    '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path fill="#232629" d="{}"/></svg>'  # a shaft too
)
ARROWS = {
    "go-previous-symbolic": "M 1 8 L 7 2 V 7 H 15 V 9 H 7 V 14 Z",
    "go-next-symbolic": "M 15 8 L 9 2 V 7 H 1 V 9 H 9 V 14 Z",
}
CHEVRON_PX = 4  # the widest row of a chevron's ink: its stroke, slanted; an arrow's shaft is much wider


def use_arrow_theme(home: Path) -> None:
    """Choose an icon theme whose "back" and "forward" are arrows, as Papirus' are."""
    theme = home / ".icons" / "Arrows"
    (theme / "scalable" / "actions").mkdir(parents=True)
    (theme / "index.theme").write_text(ARROW_THEME, encoding="utf-8")
    for name, path in ARROWS.items():
        (theme / "scalable" / "actions" / f"{name}.svg").write_text(ARROW_SVG.format(path), encoding="utf-8")
    settings = home / ".config" / "gtk-4.0" / "settings.ini"
    settings.parent.mkdir(parents=True)
    settings.write_text("[Settings]\ngtk-icon-theme-name=Arrows\n", encoding="utf-8")


def ink_rows(drive: Drive, columns: range) -> list[tuple[int, int]]:
    """The first and last inked column of each row of the mark in ``columns`` of the bar, from its top to its bottom."""
    shot = drive.shot()
    rows = []
    for y in range(7, BAR_HEIGHT - 7):
        inked = [
            x for x in columns if sum(abs(a - b) for a, b in zip(shot.pixel(x, y), shot.pixel(x, 6), strict=True)) > 150
        ]
        if inked:
            rows.append((inked[0], inked[-1]))
    return rows


def points(rows: list[tuple[int, int]]) -> str:
    """Where a chevron points ("left", "right"), or "" for another mark."""
    if len(rows) < 6 or max(last - first + 1 for first, last in rows) > CHEVRON_PX:
        return ""
    middle = rows[len(rows) // 2]
    if min(rows[0][0], rows[-1][0]) > middle[1]:
        return "left"
    return "right" if max(rows[0][1], rows[-1][1]) < middle[0] else ""


def test_the_button_for_hidden_tray_icons_is_a_chevron_with_every_icon_theme(tmp_path: Path) -> None:
    """The mark says where the drawer goes: left when closed, right when open; no theme makes it an arrow (#480)."""
    with running_bar("native", tmp_path, before=lambda _: use_arrow_theme(tmp_path / "home")) as drive:
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()  # not pinned: its icon goes into the drawer
        assert wait(lambda: drive.item("Hidden background tray icons") is not None), drive.tree()
        button = drive.item("Hidden background tray icons")
        assert button is not None
        # its place leaves out the tray's padding, so the button ends up to 10 px further to the right
        around = range(button["x"], button["x"] + button["width"] + 10)
        assert wait(lambda: points(ink_rows(drive, around)) == "left"), ink_rows(drive, around)
        mark = ink_rows(drive, around)
        drive.click(*centre(button))
        assert wait(lambda: icon_box(drive)[2] >= 14), "the drawer shows the icon"
        there = range(min(first for first, _ in mark) - 6, max(last for _, last in mark) + 7)
        assert wait(lambda: points(ink_rows(drive, there)) == "right"), ink_rows(drive, there)


def test_tray_hover_pin_does_not_cover_icon_or_drop_clicks(tmp_path: Path) -> None:
    """Resting on a tray icon shows its corner pin without taking icon clicks or dropping pin non-left clicks (#270)."""
    results: list[str] = []
    with running_bar("native", tmp_path, pinned_tray=("chatmon",)) as drive:
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()
        assert wait(lambda: icon_box(drive)[2] >= 14)

        # Rest on the icon center (0.3 s) so the hover pin appears, then left-click and right-click
        # across the center and the top-right quadrant where the old pin overlapped the icon.
        def activates() -> int:
            return sum(1 for c in app.calls if c.startswith("Activate("))

        cx, cy = icon_centre(drive)
        for dx, dy in ((0, 0), (3, -3), (6, -6)):
            before_act = activates()
            drive.pointer(cx + dx, cy + dy)
            pause(0.3)
            drive.click(cx + dx, cy + dy, button=1)
            say(
                results,
                f"bar icon left-click ({dx:+d},{dy:+d}) after hover activates app",
                wait(lambda: activates() > before_act),  # noqa: B023 - evaluated synchronously before next iteration
            )
            say(results, f"bar icon stays pinned after ({dx:+d},{dy:+d}) left-click", icon_box(drive)[2] >= 14)

            drive.pointer(cx + dx, cy + dy)
            pause(0.3)
            drive.click(cx + dx, cy + dy, button=3)
            say(
                results,
                f"bar icon right-click ({dx:+d},{dy:+d}) after hover opens menu",
                wait(lambda: bool(menu_names(drive))),
            )
            drive.click(300, 500)
            assert wait(lambda: not menu_names(drive))

        # The corner pin sits outside the 16x16 icon at the tile's top-right (`+13 px` right of icon
        # center, `-8 px` above icon center). Non-left clicks on the pin belong to the icon.
        bx, by, bw, _bh = icon_box(drive)
        pin_x, pin_y = bx + bw + 4, max(2, by - 1)
        drive.pointer(cx, cy)
        pause(0.3)
        drive.pointer(pin_x, pin_y)
        pause(0.1)
        drive.click(pin_x, pin_y, button=3)
        say(results, "right-clicking the corner pin opens the icon menu", wait(lambda: bool(menu_names(drive))))
        drive.click(300, 500)
        assert wait(lambda: not menu_names(drive))

        before_sec = sum(1 for c in app.calls if c.startswith("SecondaryActivate("))
        drive.pointer(cx, cy)
        pause(0.3)
        drive.pointer(pin_x, pin_y)
        pause(0.1)
        drive.click(pin_x, pin_y, button=2)
        say(
            results,
            "middle-clicking the corner pin triggers SecondaryActivate",
            wait(lambda: sum(1 for c in app.calls if c.startswith("SecondaryActivate(")) > before_sec),
        )
        say(results, "non-left clicks on pin keep icon pinned", icon_box(drive)[2] >= 14)

        # Left-clicking the corner pin unpins the icon into the hidden drawer.
        drive.pointer(cx, cy)
        pause(0.3)
        drive.pointer(pin_x, pin_y)
        pause(0.1)
        drive.click(pin_x, pin_y, button=1)
        say(results, "left-clicking the corner pin moves icon to hidden drawer", wait(lambda: icon_box(drive)[2] == 0))

        # Open the hidden drawer and verify the exact same hover + left/right behavior on hidden tiles.
        chevron = drive.item("Hidden background tray icons")
        assert chevron is not None, drive.tree()
        drive.click(*centre(chevron))
        say(results, "hidden drawer shows the unpinned tray icon", wait(lambda: icon_box(drive)[2] >= 14))
        pause(0.25)  # let the 190 ms horizontal slide settle before clicking
        hcx, hcy = icon_centre(drive)
        before_act = sum(1 for c in app.calls if c.startswith("Activate("))
        drive.pointer(hcx, hcy)
        pause(0.3)
        drive.click(hcx, hcy, button=1)
        say(
            results,
            "hidden icon left-click after hover activates app",
            wait(lambda: sum(1 for c in app.calls if c.startswith("Activate(")) > before_act),
        )
        drive.pointer(hcx, hcy)
        pause(0.3)
        drive.click(hcx, hcy, button=3)
        say(results, "hidden icon right-click after hover opens menu", wait(lambda: bool(menu_names(drive))))
        drive.click(300, 500)
        assert wait(lambda: not menu_names(drive))

        # Left-clicking the corner pin on the hidden tile pins the icon back to the bar.
        hbx, hby, hbw, _hbh = icon_box(drive)
        hpin_x, hpin_y = hbx + hbw + 4, max(2, hby - 1)
        drive.pointer(hcx, hcy)
        pause(0.3)
        drive.pointer(hpin_x, hpin_y)
        pause(0.1)
        drive.click(hpin_x, hpin_y, button=1)
        say(
            results,
            "left-clicking hidden icon pin returns icon to bar and hides chevron",
            wait(lambda: drive.item("Hidden background tray icons") is None and icon_box(drive)[2] >= 14),
        )
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)
