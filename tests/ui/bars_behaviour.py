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
from tests.ui.waiting import when  # noqa: E402
from tests.unit.test_bar_sources import FakeHyprland  # noqa: E402
from tests.unit.test_bar_tray import FakeApp  # noqa: E402

SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this one is the test's own Sway
DBUS_DAEMON = shutil.which("dbus-daemon") or "/usr/bin/dbus-daemon"
OFFLINE = ("BT Off", "Offline")  # what the items say without Bluetooth or NetworkManager
CLICKED = "Event(1, 'clicked'"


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


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, manager: bars.Bars, connector: str, hyprland: FakeHyprland, app: FakeApp) -> None:
        self.manager, self.connector, self.hyprland, self.app = manager, connector, hyprland, app
        self.loop = GLib.MainLoop()

    def bar(self) -> window.Bar:
        return self.manager.bars[self.connector]

    def items_say(self) -> tuple[str, str]:
        return self.bar().items["bluetooth"].get_label(), self.bar().items["network"].get_label()

    def shown(self) -> bool:
        """Whether the bar is up with Hyprland's workspaces (read off the main loop) and its items."""
        return (
            self.connector in self.manager.bars
            and list(self.bar().workspace_buttons) == [1, 2]
            and self.items_say() == OFFLINE
        )

    def step_shown(self) -> None:
        say("one bar per monitor", list(self.manager.bars) == [self.connector])
        clock = self.bar().items["clock"]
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
        say("the workspaces come from Hyprland", list(self.bar().workspace_buttons) == [1, 2])
        say("without Bluetooth or NetworkManager the items say so", self.items_say() == OFFLINE)
        self.hyprland.answers.update(answers(self.connector, 1))
        self.hyprland.send("workspacev2>>1,1")
        self.app.register()
        when(self.switched_and_registered, self.step_switched)

    def switched_and_registered(self) -> bool:
        """Whether the switch (over Hyprland's socket) and the tray item (over D-Bus) have both arrived."""
        bar = self.bar()
        return bar.workspace_buttons[1].has_css_class("active") and isinstance(bar.tray.get_first_child(), Gtk.Image)

    def step_switched(self) -> None:
        say("a workspace switch moves the highlight", self.bar().workspace_buttons[1].has_css_class("active"))
        image = self.bar().tray.get_first_child()
        say("a registered tray item appears on the bar", isinstance(image, Gtk.Image))
        assert self.manager.tray.items
        item = next(iter(self.manager.tray.items.values()))
        assert image is not None
        self.manager.tray.clicked(item, image, tray.RIGHT, 4, 4)
        when(lambda: menu_shown(image) and self.told("AboutToShow"), lambda: self.step_menu(image))

    def told(self, call: str) -> bool:
        return any(c.startswith(call) for c in self.app.calls)

    def step_menu(self, image: Gtk.Widget) -> None:
        say("a right click opens the item's menu under it", menu_shown(image))
        say("the app was told the menu is about to show", self.told("AboutToShow"))
        popover = next((c for c in _children(image) if isinstance(c, Gtk.PopoverMenu)), None)
        image.activate_action("dbusmenu.item1", None)
        when(lambda: self.told(CLICKED), lambda: self.step_chosen(popover))

    def step_chosen(self, popover: Gtk.PopoverMenu | None) -> None:
        say("choosing a menu entry tells the app", self.told(CLICKED))
        if popover is not None:
            popover.popdown()
        manager = self.manager
        manager._minute()
        manager._battery_changed()
        manager._bluetooth_changed()
        manager._network_changed()
        manager._volume_changed()
        say("the items refresh when their sources change", self.bar().items["clock"].get_label() != "")
        sway("create_output")
        when(self.added_bar, self.step_added)

    def added(self) -> str:
        return next((name for name in self.manager.bars if name != self.connector), "")

    def added_bar(self) -> bool:
        """Whether the compositor's new output has its bar."""
        return len(self.manager.bars) == 2 and self.added().startswith("HEADLESS-")

    def step_added(self) -> None:
        say("a new monitor gets its own bar, named for its output", self.added_bar())
        sway("output", self.added(), "unplug")
        when(lambda: list(self.manager.bars) == [self.connector], self.step_removed)

    def step_removed(self) -> None:
        say("an unplugged monitor's bar goes", list(self.manager.bars) == [self.connector])
        self.loop.quit()


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
    display = Gdk.Display.get_default()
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
    feeds = bars.Feeds(sources.Hyprland(folder), None, None, connect())
    manager = bars.Bars(config.BarConfig(clock_click="clock-menu"), display, feeds, Path.home())
    manager.show()
    scenario = Scenario(manager, connector, hyprland, app)
    when(scenario.shown, scenario.step_shown)
    GLib.timeout_add_seconds(40, scenario.loop.quit)
    scenario.loop.run()
    hyprland.close()
    daemon.terminate()
    daemon.wait(timeout=5)
    return 0


def menu_shown(image: Gtk.Widget) -> bool:
    """Whether the tray item's menu is up (the app sends its layout over D-Bus first)."""
    popover = next((c for c in _children(image) if isinstance(c, Gtk.PopoverMenu)), None)
    return popover is not None and popover.get_visible()


def _children(widget: Gtk.Widget) -> list[Gtk.Widget]:
    found, child = [], widget.get_first_child()
    while child is not None:
        found.append(child)
        child = child.get_next_sibling()
    return found


if __name__ == "__main__":
    sys.exit(main())
