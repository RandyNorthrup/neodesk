"""Drives the bar manager and the tray menu inside a real compositor and prints one result per line."""

import atexit
import json
import os
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

import cairo  # noqa: E402
from gi.repository import Gdk, Gio, GLib, Gtk, PangoCairo  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, sources, tray, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.unit.test_bar_sources import FakeHyprland  # noqa: E402
from tests.unit.test_bar_tray import FakeApp  # noqa: E402

STEP_MS = 400
SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this one is the test's own Sway
DBUS_DAEMON = shutil.which("dbus-daemon") or "/usr/bin/dbus-daemon"


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


def sway(*command: str) -> None:
    socket = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("sway-ipc.*.sock"))
    subprocess.run([SWAYMSG, "-s", str(socket), *command], check=True, capture_output=True)  # noqa: S603


def answers(connector: str, active: int) -> dict[str, str]:
    listed = [{"id": n, "name": str(n), "monitor": connector} for n in (1, 2)]
    return {
        "j/workspaces": json.dumps(listed),
        "j/monitors": json.dumps(
            [
                {
                    "name": connector,
                    "activeWorkspace": {"id": active},
                    "width": 1280,
                    "height": 800,
                    "scale": 1.0,
                    "x": 0,
                    "y": 0,
                }
            ]
        ),
        "j/clients": "[]",
        "j/activeworkspace": json.dumps({"name": str(active)}),
    }


def private_bus() -> tuple[subprocess.Popen[str], Callable[[], Gio.DBusConnection]]:
    daemon = subprocess.Popen(  # noqa: S603 - the system's dbus-daemon, a fixed command
        [DBUS_DAEMON, "--session", "--nofork", "--print-address"], stdout=subprocess.PIPE, text=True
    )
    assert daemon.stdout is not None
    address = daemon.stdout.readline().strip()

    def connect() -> Gio.DBusConnection:
        flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        return Gio.DBusConnection.new_for_address_sync(address, flags, None, None)

    return daemon, connect


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
    display = Gdk.Display.get_default()
    assert display is not None
    assert display is not None
    monitor = display.get_monitors().get_item(0)
    assert isinstance(monitor, Gdk.Monitor)
    connector = monitor.get_connector() or ""
    folder = Path(tempfile.mkdtemp(dir=os.environ["XDG_RUNTIME_DIR"]))
    hyprland = FakeHyprland(folder, answers(connector, 2))
    daemon, connect = private_bus()
    atexit.register(daemon.terminate)  # however this script ends: a left-over daemon holds the test's output open
    app = FakeApp(connect())
    app.export()
    feeds = bars.Feeds(sources.Hyprland(folder), None, None, None, connect())
    manager = bars.Bars(config.BarConfig(clock_click="clock-menu"), display, feeds, Path.home())
    manager.show()
    loop = GLib.MainLoop()

    def bar() -> window.Bar:
        return manager.bars[connector]

    def step_shown() -> bool:
        say("one bar per monitor", list(manager.bars) == [connector])
        clock = bar().items["clock"]
        context = clock.layout().get_context()
        options = PangoCairo.context_get_font_options(context)
        say(
            "the bar draws text as Waybar's GTK 3 did",
            (
                context.get_round_glyph_positions()
                and options is not None
                and options.get_hint_metrics() == cairo.HINT_METRICS_ON
            ),
        )
        settings = Gtk.Settings.get_default()
        say(
            "the rest of the process keeps GTK 4's text rendering",
            settings is not None and settings.props.gtk_font_rendering == Gtk.FontRendering.AUTOMATIC,
        )
        say("the workspaces come from Hyprland", list(bar().workspace_buttons) == [1, 2])
        say(
            "without Bluetooth or NetworkManager the items say so",
            (bar().items["bluetooth"].get_label(), bar().items["network"].get_label()) == ("BT Off", "Offline"),
        )
        hyprland.answers.update(answers(connector, 1))
        hyprland.send("workspacev2>>1,1")
        app.register()
        GLib.timeout_add(STEP_MS, step_switched)
        return False

    def step_switched() -> bool:
        say("a workspace switch moves the highlight", bar().workspace_buttons[1].has_css_class("active"))
        image = bar().tray.get_first_child()
        say("a registered tray item appears on the bar", isinstance(image, Gtk.Image))
        assert manager.tray.items
        item = next(iter(manager.tray.items.values()))
        assert image is not None
        manager.tray.clicked(item, image, tray.RIGHT, 4, 4)
        GLib.timeout_add(STEP_MS, lambda: step_menu(image))
        return False

    def step_menu(image: Gtk.Widget) -> bool:
        popover = next((c for c in _children(image) if isinstance(c, Gtk.PopoverMenu)), None)
        say("a right click opens the item's menu under it", popover is not None and popover.get_visible())
        say("the app was told the menu is about to show", any(c.startswith("AboutToShow") for c in app.calls))
        image.activate_action("dbusmenu.item1", None)
        GLib.timeout_add(STEP_MS, lambda: step_chosen(popover))
        return False

    def step_chosen(popover: Gtk.PopoverMenu | None) -> bool:
        say("choosing a menu entry tells the app", any(c.startswith("Event(1, 'clicked'") for c in app.calls))
        if popover is not None:
            popover.popdown()
        manager._minute()
        manager._battery_changed()
        manager._bluetooth_changed()
        manager._network_changed()
        manager._volume_changed()
        say("the items refresh when their sources change", bar().items["clock"].get_label() != "")
        sway("create_output")
        GLib.timeout_add(STEP_MS * 2, step_added)
        return False

    def step_added() -> bool:
        added = next((name for name in manager.bars if name != connector), "")
        say(
            "a new monitor gets its own bar, named for its output",
            len(manager.bars) == 2 and added.startswith("HEADLESS-"),
        )
        sway("output", added, "unplug")
        GLib.timeout_add(STEP_MS * 2, step_removed)
        return False

    def step_removed() -> bool:
        say("an unplugged monitor's bar goes", list(manager.bars) == [connector])
        loop.quit()
        return False

    GLib.timeout_add(STEP_MS * 2, step_shown)
    GLib.timeout_add_seconds(20, loop.quit)
    loop.run()
    hyprland.close()
    daemon.terminate()
    daemon.wait(timeout=5)
    return 0


def _children(widget: Gtk.Widget) -> list[Gtk.Widget]:
    found, child = [], widget.get_first_child()
    while child is not None:
        found.append(child)
        child = child.get_next_sibling()
    return found


if __name__ == "__main__":
    sys.exit(main())
