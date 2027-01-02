# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in UI tests for the native bar's 30 px Slide-Out App Menu & Smart Widget Bar.

Verifies the full product contract in a real headless Sway session:
- Discreet symmetrical centered bottom hairline indicator is always available, even when the focused app exports
  no menu bar (defaulting straight to the customizable secondary smart-widget & quick-action strip with right-side
  Settings gear and zero "SHIFT" chip).
- Clicking open space on the top bar (or invoking ``neodesk bar menubar toggle``) slides down a 30 px tray
  flush beneath the bar.
- When the focused app exports a DBusMenu hierarchy, the tray shows its left-aligned menu items.
- Strictly manual toggle: clicking outside on the desktop, clicking open space on the tray itself, pressing
  ``Escape``, or picking a menu action NEVER closes the slide-out tray.
- Clicking open space on the top bar again (or toggling via keybinding/CLI) hides the tray cleanly.
"""

import json
import os
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

import gi
import pytest

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from tests.ui import native_bar  # noqa: E402
from tests.ui.bar_drive import WIDTH, Drive, pause, running_bar, say, wait, workspaces_answers  # noqa: E402

pytestmark = pytest.mark.ui

BAR_HEIGHT = 30
MENUBAR_BUS = "org.neodesk.Bar.MenuBar"
MENUBAR_PATH = "/org/neodesk/Bar/MenuBar"
MENUBAR_IFACE = "org.neodesk.Bar.MenuBar"
APP_MENU_PATH = "/AppMenu"
SETTLE_S = 0.35

DBUSMENU_XML = """
<node>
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

APP_LAYOUT: tuple[int, dict[str, GLib.Variant], list[GLib.Variant]] = (
    0,
    {},
    [
        GLib.Variant(
            "(ia{sv}av)",
            (
                10,
                {"label": GLib.Variant("s", "_File"), "children-display": GLib.Variant("s", "submenu")},
                [
                    GLib.Variant("(ia{sv}av)", (11, {"label": GLib.Variant("s", "_New")}, [])),
                    GLib.Variant("(ia{sv}av)", (12, {"label": GLib.Variant("s", "_Quit")}, [])),
                ],
            ),
        ),
        GLib.Variant(
            "(ia{sv}av)",
            (
                20,
                {"label": GLib.Variant("s", "_Edit"), "children-display": GLib.Variant("s", "submenu")},
                [GLib.Variant("(ia{sv}av)", (21, {"label": GLib.Variant("s", "_Copy")}, []))],
            ),
        ),
        GLib.Variant("(ia{sv}av)", (30, {"label": GLib.Variant("s", "_View")}, [])),
        GLib.Variant("(ia{sv}av)", (40, {"label": GLib.Variant("s", "_Help")}, [])),
    ],
)


@dataclass
class MockMenuApp:
    """An application exporting a DBusMenu hierarchy over the test session bus."""

    bus: Gio.DBusConnection
    calls: list[str] = field(default_factory=list)

    def export(self) -> None:
        node = Gio.DBusNodeInfo.new_for_xml(DBUSMENU_XML)
        self.bus.register_object(APP_MENU_PATH, node.interfaces[0], self._call, None, None)

    def _call(self, *args: object) -> None:
        method, params, invocation = args[4], args[5], args[6]
        assert isinstance(params, GLib.Variant)
        assert isinstance(invocation, Gio.DBusMethodInvocation)
        self.calls.append(f"{method}{params.unpack()}")
        if method == "GetLayout":
            invocation.return_value(GLib.Variant("(u(ia{sv}av))", (1, APP_LAYOUT)))
        elif method == "AboutToShow":
            invocation.return_value(GLib.Variant("(b)", (False,)))
        else:
            invocation.return_value(None)

    def register_for(self, app_id: str) -> None:
        self.bus.call_sync(
            MENUBAR_BUS,
            MENUBAR_PATH,
            MENUBAR_IFACE,
            "SetAppMenu",
            GLib.Variant("(sss)", (app_id, self.bus.get_unique_name() or "", APP_MENU_PATH)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )


def _session_bus(drive: Drive) -> Gio.DBusConnection:
    return Gio.DBusConnection.new_for_address_sync(
        drive.env["DBUS_SESSION_BUS_ADDRESS"],
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None,
        None,
    )


def _menubar_state(bus: Gio.DBusConnection) -> tuple[bool, bool] | None:
    """Whether the menu bar is available and open; None while the bar that starts hasn't taken its name yet."""
    try:
        reply = bus.call_sync(
            MENUBAR_BUS,
            MENUBAR_PATH,
            MENUBAR_IFACE,
            "State",
            None,
            GLib.VariantType("(bb)"),
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
    except GLib.Error as error:
        if error.matches(Gio.dbus_error_quark(), Gio.DBusError.SERVICE_UNKNOWN):
            return None
        raise
    available, is_open = reply.unpack()
    return bool(available), bool(is_open)


def _menubar_toggle_cli(drive: Drive, cli_bin: Path) -> None:
    subprocess.run(  # noqa: S603 - freshly built workspace neodesk CLI against private test session bus
        [str(cli_bin), "bar", "menubar", "toggle"],
        env=drive.env,
        check=True,
        capture_output=True,
        timeout=10,
    )


def _tray_buttons(drive: Drive) -> list[dict[str, object]]:
    return [n for n in drive.find("button") if n["window"] != 0 and n["name"] in {"File", "Edit", "View", "Help"}]


def _centre(node: dict[str, object], y_offset: float = 0.0) -> tuple[float, float]:
    x = node["x"]
    y = node["y"]
    w = node["width"]
    h = node["height"]
    assert isinstance(x, (int, float))
    assert isinstance(y, (int, float))
    assert isinstance(w, (int, float))
    assert isinstance(h, (int, float))
    return float(x) + float(w) / 2.0, y_offset + float(y) + float(h) / 2.0


def _build_cli() -> Path:
    assert native_bar.CARGO is not None
    subprocess.run(  # noqa: S603 - cargo building this repository's neodesk CLI
        [native_bar.CARGO, "build", "--quiet", "-p", "neodesk", "--bin", "neodesk"],
        cwd=native_bar.ROOT,
        env=native_bar.BUILD_ENV,
        check=True,
        timeout=native_bar.BUILD_TIMEOUT_S,
    )
    return native_bar.TARGET / "neodesk"


def test_slideout_app_menubar_tray_is_strictly_manual(tmp_path: Path) -> None:
    """Always-available slide-out bar defaults to smart widget strip, and shows DBusMenu when registered."""
    cli_bin = _build_cli()
    answers = workspaces_answers("HEADLESS-1", (1, 2), 2) | {
        "j/activewindow": json.dumps({"class": "editor", "address": "0x100"}),
    }
    results: list[str] = []
    with running_bar("native", tmp_path, answers=answers) as drive:
        bus = _session_bus(drive)
        assert wait(lambda: _menubar_state(bus) == (True, False))

        # 1. Even with no app menu exported, the slide-out bar is available (closed until toggled) and opens
        # directly onto the customizable secondary smart-widget & quick-action strip with no "SHIFT" chip.
        say(
            results,
            "tray starts closed before manual toggle",
            drive.shot().lit_box(BAR_HEIGHT, BAR_HEIGHT + 80) is None,
        )
        drive.click(300, BAR_HEIGHT // 2)
        say(
            results,
            "clicking open bar space with no app menu opens the secondary smart widget strip",
            wait(lambda: _menubar_state(bus) == (True, True)),
        )
        say(
            results,
            "secondary strip shows right-pinned Settings gear and quick-action groups with no SHIFT chip",
            wait(
                lambda: any(
                    "Customize Slide-Out Bar" in str(n.get("name", ""))
                    for n in drive.find("button")
                    if n["window"] != 0
                )
            )
            and not any(str(n.get("name", "")).strip() == "SHIFT" for n in drive.tree() if n["window"] != 0),
        )
        pause(SETTLE_S)
        secondary_box = drive.shot().lit_box(BAR_HEIGHT, BAR_HEIGHT + 90)
        say(
            results,
            "secondary strip sits flush under the bar at exact bar height (30 px)",
            secondary_box is not None
            and secondary_box[1] == BAR_HEIGHT
            and secondary_box[3] == BAR_HEIGHT
            and secondary_box[2] == WIDTH,
        )
        drive.click(300, BAR_HEIGHT // 2)
        say(
            results,
            "clicking open bar space closes the secondary strip",
            wait(lambda: _menubar_state(bus) == (True, False))
            and wait(lambda: drive.shot().lit_box(BAR_HEIGHT, BAR_HEIGHT + 80) is None),
        )

        # 2. Focused app exports DBusMenu -> tray stays closed until toggled, then shows left-aligned app menu items.
        app = MockMenuApp(bus)
        app.export()
        app.register_for("editor")
        say(
            results,
            "menu stays available and closed until manually toggled",
            wait(lambda: _menubar_state(bus) == (True, False)),
        )
        pause(SETTLE_S)
        say(
            results,
            "tray stays closed until manually toggled",
            drive.shot().lit_box(BAR_HEIGHT, BAR_HEIGHT + 80) is None,
        )

        # 3. Left-clicking open space on the top bar slides down a 30 px tray flush below the bar.
        drive.click(300, BAR_HEIGHT // 2)
        say(
            results,
            "clicking open bar space opens the slide-out tray",
            wait(lambda: _menubar_state(bus) == (True, True)),
        )
        say(results, "menu items appear in the slide-out tray", wait(lambda: len(_tray_buttons(drive)) == 4))
        pause(SETTLE_S)
        tray_box = drive.shot().lit_box(BAR_HEIGHT, BAR_HEIGHT + 90)
        say(
            results,
            "tray sits flush under the bar at exact bar height (30 px)",
            tray_box is not None and tray_box[1] == BAR_HEIGHT and tray_box[3] == BAR_HEIGHT and tray_box[2] == WIDTH,
        )
        buttons = _tray_buttons(drive)
        xs = [int(b["x"]) for b in buttons if isinstance(b["x"], (int, float))]
        names = [str(b["name"]) for b in buttons]
        say(results, "mnemonics stripped in left-to-right order", names == ["File", "Edit", "View", "Help"])
        say(results, "menu items are left-aligned", len(xs) == 4 and xs[0] < WIDTH // 4 and xs == sorted(xs))

        # 4. Strictly manual: desktop click, tray click, and Esc must NEVER close the tray.
        drive.click(300, 500)
        pause(SETTLE_S)
        say(
            results,
            "clicking desktop never closes the tray",
            _menubar_state(bus) == (True, True) and len(_tray_buttons(drive)) == 4,
        )

        drive.keys("Escape")
        pause(SETTLE_S)
        say(
            results,
            "pressing Escape never closes the tray",
            _menubar_state(bus) == (True, True) and len(_tray_buttons(drive)) == 4,
        )

        drive.click(WIDTH - 120, BAR_HEIGHT + BAR_HEIGHT // 2)
        pause(SETTLE_S)
        say(
            results,
            "clicking open space on the slide-out tray itself never closes it",
            _menubar_state(bus) == (True, True) and len(_tray_buttons(drive)) == 4,
        )

        # 5. Opening a dropdown menu, dismissing it with Esc, and triggering an item all keep the tray pinned open.
        file_btn = next(b for b in _tray_buttons(drive) if b["name"] == "File")
        drive.click(*_centre(file_btn, BAR_HEIGHT))
        assert wait(lambda: any(n["name"] == "New" for n in drive.find("menu item")), 4.0), (
            f"dropdown did not open; file_btn={file_btn}, tray_box={tray_box}, results={results}, "
            f"shot_below={drive.shot().lit_box(BAR_HEIGHT * 2, BAR_HEIGHT * 2 + 120)}, "
            f"menu_nodes={[n for n in drive.tree() if n['window'] != 0]}"
        )
        say(results, "clicking File opens its dropdown", True)
        drive.keys("Escape")
        say(
            results,
            "Esc closes only the dropdown while keeping the 30 px tray open",
            wait(lambda: not any(n["name"] == "New" for n in drive.find("menu item")), 4.0)
            and _menubar_state(bus) == (True, True),
        )
        drive.click(*_centre(file_btn, BAR_HEIGHT))
        assert wait(lambda: any(n["name"] == "New" for n in drive.find("menu item")), 4.0), (
            f"second dropdown click did not open; results={results}"
        )
        dropdown_box = drive.shot().lit_box(BAR_HEIGHT * 2, BAR_HEIGHT * 2 + 120)
        assert dropdown_box is not None
        drive.click(dropdown_box[0] + dropdown_box[2] / 2.0, dropdown_box[1] + 18)
        say(
            results,
            "choosing a menu item notifies the app and keeps the tray open",
            wait(lambda: any(c.startswith("Event(11, 'clicked'") for c in app.calls))
            and _menubar_state(bus) == (True, True),
        )

        # 6. Manual close via open bar space, then toggle open & closed via CLI/keybinding command.
        drive.click(300, BAR_HEIGHT // 2)
        say(results, "clicking open bar space again hides the tray", wait(lambda: _menubar_state(bus) == (True, False)))
        say(
            results,
            "tray disappears completely when hidden",
            wait(lambda: drive.shot().lit_box(BAR_HEIGHT, BAR_HEIGHT + 80) is None),
        )

        _menubar_toggle_cli(drive, cli_bin)
        say(results, "neodesk bar menubar toggle opens the tray", wait(lambda: _menubar_state(bus) == (True, True)))
        _menubar_toggle_cli(drive, cli_bin)
        say(results, "neodesk bar menubar toggle closes the tray", wait(lambda: _menubar_state(bus) == (True, False)))
        assert drive.alive()

    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


def test_appmenu_registrar_matches_hyprland_window_by_pid(tmp_path: Path) -> None:
    """XWayland/Qt/Electron apps registering via com.canonical.AppMenu.Registrar match by Unix PID on Hyprland."""
    answers = workspaces_answers("HEADLESS-1", (1, 2), 2) | {
        "j/activewindow": json.dumps({"class": "vlc", "address": "0x5561abcde000", "pid": os.getpid()}),
    }
    with running_bar("native", tmp_path, answers=answers) as drive:
        bus = _session_bus(drive)
        assert wait(lambda: _menubar_state(bus) == (True, False))

        app = MockMenuApp(bus)
        app.export()
        bus.call_sync(
            "com.canonical.AppMenu.Registrar",
            "/com/canonical/AppMenu/Registrar",
            "com.canonical.AppMenu.Registrar",
            "RegisterWindow",
            GLib.Variant("(uo)", (0x04000001, APP_MENU_PATH)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )

        drive.click(300, BAR_HEIGHT // 2)
        assert wait(lambda: _menubar_state(bus) == (True, True))
        assert wait(lambda: len(_tray_buttons(drive)) == 4), "PID-matched Registrar app menu did not load"
        assert drive.alive()
