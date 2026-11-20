"""Drives the bar inside a real compositor and prints one result per line."""

import sys
import time
from collections.abc import Callable

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, sources, thumbnails, tray, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402

MAPPED_MS = 400
CHECK_EARLY_MS = 300  # before GTK 3's 500 ms hover wait: no preview yet
CHECK_LATE_MS = 400  # 700 ms after entering: the preview is up
BROWSE_CHECK_MS = 150  # browsing: the next preview shows after 60 ms
WIDTH = 1280


class Pictures:
    """The thumbnail store, with fixed pictures (no Hyprland or grim in the test compositor)."""

    def __init__(self) -> None:
        self.listeners: list[Callable[[str], None]] = []
        self.refreshed: list[str] = []
        pixels = GLib.Bytes.new(bytes([183, 110, 121, 255]) * 640 * 400)
        texture = Gdk.MemoryTexture.new(640, 400, Gdk.MemoryFormat.R8G8B8A8, pixels, 640 * 4)
        self.pictures = {name: thumbnails.Picture(texture, time.monotonic(), 2) for name in ("1", "2")}

    def refresh(self, name: str) -> None:
        self.refreshed.append(name)


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


def motion_of(button: Gtk.Widget) -> Gtk.EventControllerMotion:
    controllers = button.observe_controllers()
    for index in range(controllers.get_n_items()):
        controller = controllers.get_item(index)
        if isinstance(controller, Gtk.EventControllerMotion):
            return controller
    raise LookupError


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
    display = Gdk.Display.get_default()
    assert display is not None
    window.install_css(display)
    thumbnails.install_css(display)
    ran: list[tuple[str, str]] = []
    switched: list[int] = []
    store = Pictures()
    commands = window.Commands.of(config.BarConfig(clock_click="clock-menu", bluetooth_right_click="blueman"))
    wiring = window.Wiring(commands, switched.append, lambda c, a: ran.append((c, a)), store)  # type: ignore[arg-type]
    monitor = display.get_monitors().get_item(0)
    assert isinstance(monitor, Gdk.Monitor)
    connector = monitor.get_connector() or ""
    bar = window.Bar(monitor, connector, wiring)
    state = bars.state_example()
    state.workspaces = sources.Workspaces(
        (sources.Workspace(1, "1", connector), sources.Workspace(2, "2", connector)), {connector: 2}
    )
    bar.update(state)
    icons = tray.Tray(None)
    icons.widgets(bar.tray)
    bar.show()
    loop = GLib.MainLoop()
    assert bar.preview is not None
    preview = bar.preview

    def step_mapped() -> bool:
        say("the bar spans the output, 30 px tall", (bar.window.get_width(), bar.window.get_height()) == (WIDTH, 30))
        say("the bar reserves its height", layer_shell._lib.get_exclusive_zone(bar.window) == window.HEIGHT_PX)
        shown = [bar.items[n].get_label() for n in ("clock", "bluetooth", "network", "volume", "battery")]
        say(
            "the items say what Waybar said",
            shown == ["Fri Nov 20  09:14 AM", "BT On", "Wi-Fi Wireless", "Vol 40%", "Plugged in 100%"],
        )
        one, two = bar.workspace_buttons[1], bar.workspace_buttons[2]
        say("the active workspace is highlighted", two.has_css_class("active") and not one.has_css_class("active"))
        clock = bar.items["clock"]
        bar._clicked("clock", clock, window.LEFT_BUTTON)
        command, anchor = ran[-1]
        x, width, bar_width = (int(v) for v in anchor.split(","))
        say("clicking the clock runs its command", command == "clock-menu")
        say("the command is told where the item is", abs(x + width / 2 - WIDTH / 2) <= 2 and bar_width == WIDTH)
        bar._clicked("bluetooth", bar.items["bluetooth"], window.RIGHT_BUTTON)
        bar._clicked("bluetooth", bar.items["bluetooth"], window.LEFT_BUTTON)  # nothing set for a left click
        say(
            "a right click runs the right-click command, an unset click nothing", [c for c, _ in ran[1:]] == ["blueman"]
        )
        one.emit("clicked")
        say("clicking a workspace button shows that workspace", switched == [1])
        motion_of(one).emit("enter", 4.0, 10.0)
        GLib.timeout_add(CHECK_EARLY_MS, step_early)
        return False

    def step_early() -> bool:
        say("no preview before the hover wait", not preview.window.get_visible())
        motion_of(bar.workspace_buttons[1]).emit("motion", 6.0, 10.0)  # moving restarts the wait, as in GTK 3
        GLib.timeout_add(CHECK_EARLY_MS, step_still_waiting)
        return False

    def step_still_waiting() -> bool:
        say("moving on the button restarts the wait", not preview.window.get_visible())
        GLib.timeout_add(CHECK_LATE_MS, step_shown)
        return False

    def step_shown() -> bool:
        say("the preview shows after resting on the button", preview.window.get_visible() and preview.showing == "1")
        say(
            "the preview is the thumbnail at 320 px",
            (preview.thumbnail.get_width(), preview.thumbnail.get_height()) == (320, 200),
        )
        say("hovering refreshes the picture", store.refreshed == ["1"])
        left = layer_shell._lib.get_margin(preview.window, layer_shell._lib.Edge.LEFT)
        top = layer_shell._lib.get_margin(preview.window, layer_shell._lib.Edge.TOP)
        say("it hangs 4 px under the bar, slid to stay on screen", (left, top) == (0, thumbnails.GAP_PX))
        motion_of(bar.workspace_buttons[1]).emit("leave")
        say("leaving the button hides it", not preview.window.get_visible())
        motion_of(bar.workspace_buttons[2]).emit("enter", 4.0, 10.0)
        GLib.timeout_add(BROWSE_CHECK_MS, step_browsing)
        return False

    def step_browsing() -> bool:
        say("the next button's preview shows at once while browsing", preview.showing == "2")
        bar.workspace_buttons[2].emit("clicked")
        say("a click hides the preview", not preview.window.get_visible())
        state.workspaces = sources.Workspaces(
            tuple(sources.Workspace(n, str(n), connector) for n in (1, 2, 3)), {connector: 3}
        )
        bar.update(state)
        three = bar.workspace_buttons.get(3)
        say(
            "new workspaces get buttons",
            list(bar.workspace_buttons) == [1, 2, 3] and three is not None and three.has_css_class("active"),
        )
        say("an empty tray takes no room", not bar.tray.get_visible())
        small = tray.Pixmap(2, 2, GLib.Bytes.new(bytes([255, 255, 0, 0]) * 4))
        big = tray.Pixmap(32, 32, GLib.Bytes.new(bytes([255, 0, 0, 255]) * 32 * 32))
        icons.items["chatmon"] = tray.Item(
            "chatmon", ":1.9", "/StatusNotifierItem", title="chatmon", pixmaps=(small, big)
        )
        icons._notify("chatmon")
        image = bar.tray.get_first_child()
        say(
            "a tray item shows its icon",
            bar.tray.get_visible() and isinstance(image, Gtk.Image) and image.get_paintable() is not None,
        )
        say("at Waybar's 16 px", isinstance(image, Gtk.Image) and image.get_pixel_size() == tray.ICON_PX)
        drawn = image.get_paintable() if isinstance(image, Gtk.Image) else None
        icons.items["chatmon"] = tray.Item(
            "chatmon", ":1.9", "/StatusNotifierItem", title="chatmon (2)", tooltip="2 new", pixmaps=(small, big)
        )
        icons._notify("chatmon")
        same = bar.tray.get_first_child()
        say(
            "a tooltip change keeps the icon as it is",
            same is image
            and isinstance(same, Gtk.Image)
            and same.get_paintable() is drawn
            and same.get_tooltip_text() == "2 new",
        )
        icons.items["chatmon"] = tray.Item("chatmon", ":1.9", "/x", status="Passive")
        icons._notify("chatmon")
        say("a passive item is hidden", not bar.tray.get_visible())
        bar.close()
        loop.quit()
        return False

    GLib.timeout_add(MAPPED_MS, step_mapped)
    GLib.timeout_add_seconds(20, loop.quit)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
