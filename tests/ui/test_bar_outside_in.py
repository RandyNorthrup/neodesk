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

import gi
import pytest

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from neodesk.bar import sources, text, tray  # noqa: E402
from tests.ui.bar_drive import IMPLEMENTATIONS, WIDTH, Drive, pause, running_bar, say, wait, workspaces_answers  # noqa: E402
from tests.ui.harness import Session  # noqa: E402
from tests.unit.test_bar_tray import ITEM_XML, LAYOUT  # noqa: E402

pytestmark = pytest.mark.ui

ROOT = Path(__file__).parents[2]
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
PW_METADATA = shutil.which("pw-metadata") or "/usr/bin/pw-metadata"
PW_CLI = shutil.which("pw-cli") or "/usr/bin/pw-cli"
PIPEWIRE_CONFIG = ROOT / "tests" / "fixtures" / "pipewire" / "null-sink.conf"
HOVER_EARLY_S = 0.3  # before GTK 3's 500 ms hover wait
HOVER_LATE_S = 0.9  # after it
BROWSE_S = 0.45  # browsing: the next tooltip shows after 60 ms, before the 500 ms hover wait
QUIET_S = 0.8  # longer than browsing lasts after a tooltip hides
BAR_HEIGHT = 30
TOOLTIP_GAP = 4  # GTK 3's anchor padding: the tooltip hangs 4 px under the bar
ITEM_PADDING = 10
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
        self.bus.register_object(tray.DEFAULT_ITEM_PATH, node.interfaces[0], self._call, self._property, None)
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
            tray.WATCHER,
            tray.WATCHER_PATH,
            tray.WATCHER,
            "RegisterStatusNotifierItem",
            GLib.Variant("(s)", (tray.DEFAULT_ITEM_PATH,)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
            None,
        )

    def set_status(self, status: str) -> None:
        self.status = status
        self.bus.emit_signal(None, tray.DEFAULT_ITEM_PATH, tray.ITEM, "NewStatus", GLib.Variant("(s)", (status,)))


def tray_icons(drive: Drive) -> list[dict[str, object]]:
    """The tray's icons on the bar."""
    return [n for n in drive.find("image") if n["window"] == 0]


def red_square(drive: Drive) -> tuple[int, int]:
    """The size of the tray icon's picture on the bar (its pixmap is a blue square: ARGB 255, 0, 0, 255)."""
    shot = drive.shot()
    red = [
        (x, y)
        for y in range(BAR_HEIGHT)
        for x in range(WIDTH - 60, WIDTH)
        if shot.pixel(x, y)[2] > 200 > shot.pixel(x, y)[0] + 100
    ]
    if not red:
        return (0, 0)
    xs, ys = [x for x, _ in red], [y for _, y in red]
    return max(xs) - min(xs) + 1, max(ys) - min(ys) + 1


def session_connection(drive: Drive) -> Gio.DBusConnection:
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(drive.env["DBUS_SESSION_BUS_ADDRESS"], flags, None, None)


def centre(node: dict[str, int]) -> tuple[float, float]:
    return node["x"] + node["width"] / 2, node["y"] + node["height"] / 2


def bar_items(drive: Drive) -> dict[str, str]:
    """What the bar's items say, left to right (the clock, then the right-hand items)."""
    found = sorted((n for n in drive.find("button") if n["window"] == 0), key=lambda n: n["x"])
    return {n["name"]: n["name"] for n in found}


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_bar_behaves_as_waybar(implementation: str, tmp_path: Path) -> None:
    """bar_behaviour.py from outside: the bar's size and items, its click commands, previews, tray and tooltips."""
    anchor_file, right_file = tmp_path / "anchor", tmp_path / "right-clicked"
    config = (
        f"clock_click = 'printf %s \"$DROPDOWN_ANCHOR\" > {anchor_file}'\n"
        f"bluetooth_right_click = 'touch {right_file}'\n"
    )
    results: list[str] = []
    with running_bar(implementation, tmp_path, config=config, before=start_pipewire) as drive:
        assert wait(lambda: drive.item("Vol") is not None), drive.tree()
        work = json.loads(drive.sway("-t", "get_workspaces", "-r"))[0]["rect"]
        shot = drive.shot()
        say(
            results,
            "the bar spans the output, 30 px tall",
            shot.pixel(WIDTH - 2, 29) != (0, 0, 0) and shot.pixel(5, 30) == (0, 0, 0),
        )
        say(results, "the bar reserves its height", (work["y"], work["height"]) == (BAR_HEIGHT, 800 - BAR_HEIGHT))
        now = dt.datetime.now().astimezone()
        expected_battery = text.battery(sources.battery())
        shown = {n["name"] for n in drive.find("button") if n["window"] == 0}
        clocks = {text.clock(now), text.clock(now - dt.timedelta(minutes=1))}
        say(
            results,
            "the items say what Waybar said",
            bool(clocks & shown)
            and {"BT Off", "Offline", "Vol 100%"} <= shown
            and (not expected_battery or expected_battery in shown),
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
            if n["window"] == 0 and n["name"] in clocks | {text.clock(dt.datetime.now().astimezone())}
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
        say(results, "it hangs 4 px under the bar, slid to stay on screen", box[:2] == (0, BAR_HEIGHT + TOOLTIP_GAP))
        drive.pointer(400, 15)
        say(results, "leaving the button hides it", wait(lambda: tooltip_box(drive) is None, 2))
        drive.pointer(two["x"] + 4, 15)
        say(
            results,
            "the next button's preview shows at once while browsing",
            wait(lambda: tooltip_box(drive) is not None, BROWSE_S),
        )
        drive.click(two["x"] + 4, 15)
        say(results, "a click hides the preview", wait(lambda: tooltip_box(drive) is None, 2))
        drive.hyprland.answers.update(workspaces_answers("HEADLESS-1", (1, 2, 3), 3))
        drive.hyprland.send("workspace>>3")
        say(results, "new workspaces get buttons", wait(lambda: drive.item("3") is not None))
        # The tray
        say(results, "an empty tray takes no room", not [n for n in drive.find("image") if n["window"] == 0])
        app = TrayApp(session_connection(drive))
        app.export()
        app.register()
        say(results, "a tray item shows its icon", wait(lambda: tray_icons(drive)))
        red = red_square(drive)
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
                text.clock(dt.datetime.now().astimezone()),
                text.clock(dt.datetime.now().astimezone() - dt.timedelta(minutes=1)),
            }
        )
        for node in (clock, drive.item("BT")):
            assert node is not None
            drive.pointer(node["x"] + 5, 15)
            pause(HOVER_LATE_S)
        say(results, "the clock and Bluetooth have no tooltip, as in Waybar", tooltip_box(drive) is None)
        assert drive.alive()
    assert [line for line in results if not line.endswith(": True")] == []
