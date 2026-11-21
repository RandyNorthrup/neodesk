"""Drives the bar inside a real compositor and prints one result per line."""

import sys
import time
from collections.abc import Callable

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, sources, text, thumbnails, tooltip, tray, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

MAPPED_MS = 400
CHECK_EARLY_MS = 300  # before GTK 3's 500 ms hover wait: no preview yet
CHECK_LATE_MS = 400  # 700 ms after entering: the preview is up
BROWSE_CHECK_MS = 150  # browsing: the next preview shows after 60 ms
POINTER_X = -8.0  # in the network item's left padding: more than 32 px left of its centre
ITEM_PADDING_PX = 10  # the items' "padding: 0 10px"
QUIET_MS = 700  # longer than the hover wait, and than browsing lasts after a tooltip hides
LONG_OUTPUT = (
    "A sound card whose description is far longer than seventy characters, "
    "so long that its tooltip wraps onto two lines"
)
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


def item_tooltips(bar: window.Bar, state: window.State, done: Callable[[], None]) -> Callable[[], bool]:
    """The items' tooltips, step by step; returns the first step (``done`` runs after the last)."""
    tip = bar.tooltip

    def shows(item: str, shown: str) -> bool:
        return tip.window.get_visible() and tip.owner is bar.items[item] and tip.label.get_label() == shown

    def step_item_tooltip() -> bool:
        network = bar.items["network"]
        motion_of(network).emit("enter", POINTER_X, 10.0)  # near its left end: the tooltip follows the pointer
        GLib.timeout_add(CHECK_EARLY_MS, step_item_early)
        return False

    def step_item_early() -> bool:
        say("no item tooltip before the hover wait", not tip.window.get_visible())
        when(tip.window.get_visible, step_item_shown)
        return False

    def step_item_shown() -> None:
        network = bar.items["network"]
        say("resting on the network item shows its text, as Waybar did", shows("network", "Wi-Fi Wireless"))
        say("in the tooltip's glass", tip.frame.has_css_class(tooltip.FRAME) and tip.content is tip.label)
        ok, bounds = network.compute_bounds(bar.window)
        left = layer_shell._lib.get_margin(tip.window, layer_shell._lib.Edge.LEFT)
        top = layer_shell._lib.get_margin(tip.window, layer_shell._lib.Edge.TOP)
        width = tip.frame.get_preferred_size()[1].width
        pointer = bounds.get_x() + ITEM_PADDING_PX + POINTER_X  # events are relative to the item's text
        # GTK 3: centred under the item grown by 4 px, moved to within 32 px of the pointer
        centre = round(bounds.get_x()) - 4 + (round(bounds.get_width()) + 8) // 2
        expected = centre + min(0, round(pointer) - centre + 32) - width // 2
        say("it hangs 4 px under the bar, within 32 px of the pointer", ok and (left, top) == (expected, 4))
        motion_of(network).emit("motion", 30.0, 12.0)
        say("moving on the item keeps it", shows("network", "Wi-Fi Wireless"))
        motion_of(network).emit("leave")
        say("leaving the item hides it", not tip.window.get_visible())
        motion_of(bar.items["volume"]).emit("enter", 10.0, 10.0)
        GLib.timeout_add(BROWSE_CHECK_MS, step_volume)

    def step_volume() -> bool:
        say("the next item's tooltip shows at once while browsing", shows("volume", "Built-in Audio Analog Stereo"))
        state.output = "USB Headset"
        bar.update(state)
        say("a tooltip that is up follows its item's state", shows("volume", "USB Headset"))
        one_line = tip.label.get_height()
        state.output = LONG_OUTPUT
        bar.update(state)
        when(lambda: tip.label.get_height() > one_line, step_wrapped)
        return False

    def step_wrapped() -> None:
        label = tip.label
        width, height = label.layout().get_pixel_size()
        unwrapped = label.layout().copy()
        unwrapped.set_width(-1)
        say(
            "a long text wraps at GTK 3's 70 characters",
            label.layout().get_line_count() == 2 and width < unwrapped.get_pixel_size()[0] and height > 0,
        )
        bar._clicked("volume", bar.items["volume"], 2)  # a middle click: no command, no flyout
        say("a click hides the tooltip", not tip.window.get_visible())
        GLib.timeout_add(QUIET_MS, quiet_items(bar, state, done))

    return step_item_tooltip


def quiet_items(bar: window.Bar, state: window.State, done: Callable[[], None]) -> Callable[[], bool]:
    """The battery's tooltip, then the items without one; returns the first step."""
    tip = bar.tooltip

    def step_battery() -> bool:
        state.battery = text.BatteryState(68, text.Power.DISCHARGING, 2.430001735687256)
        bar.update(state)
        battery = bar.items["battery"]
        motion_of(battery).emit("enter", battery.get_width() / 2, 10.0)
        when(tip.window.get_visible, step_battery_shown)
        return False

    def step_battery_shown() -> None:
        say(
            "the battery's tooltip is Waybar's estimate",
            tip.owner is bar.items["battery"] and tip.label.get_label() == "Empty in 2 h 25 min",
        )
        right = (
            layer_shell._lib.get_margin(tip.window, layer_shell._lib.Edge.LEFT)
            + tip.frame.get_preferred_size()[1].width
        )
        say("slid to the monitor's edge, as GTK 3 slid it", right == WIDTH)
        motion_of(bar.items["battery"]).emit("leave")
        GLib.timeout_add(QUIET_MS, step_silent)

    def step_silent() -> bool:
        for name in ("clock", "bluetooth"):
            motion_of(bar.items[name]).emit("enter", 5.0, 10.0)
        GLib.timeout_add(QUIET_MS, step_silent_checked)
        return False

    def step_silent_checked() -> bool:
        say("the clock and Bluetooth have no tooltip, as in Waybar", not tip.window.get_visible() and tip.owner is None)
        done()
        return False

    return step_battery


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
        say("no preview before the hover wait", not bar.tooltip.window.get_visible())
        motion_of(bar.workspace_buttons[1]).emit("motion", 6.0, 10.0)  # moving restarts the wait, as in GTK 3
        GLib.timeout_add(CHECK_EARLY_MS, step_still_waiting)
        return False

    def step_still_waiting() -> bool:
        say("moving on the button restarts the wait", not bar.tooltip.window.get_visible())
        GLib.timeout_add(CHECK_LATE_MS, step_shown)
        return False

    def step_shown() -> bool:
        say(
            "the preview shows after resting on the button", bar.tooltip.window.get_visible() and preview.showing == "1"
        )
        say(
            "the preview is the thumbnail at 320 px",
            (preview.thumbnail.get_width(), preview.thumbnail.get_height()) == (320, 200),
        )
        say("hovering refreshes the picture", store.refreshed == ["1"])
        left = layer_shell._lib.get_margin(bar.tooltip.window, layer_shell._lib.Edge.LEFT)
        top = layer_shell._lib.get_margin(bar.tooltip.window, layer_shell._lib.Edge.TOP)
        say("it hangs 4 px under the bar, slid to stay on screen", (left, top) == (0, tooltip.ANCHOR_PADDING_PX))
        motion_of(bar.workspace_buttons[1]).emit("leave")
        say("leaving the button hides it", not bar.tooltip.window.get_visible())
        motion_of(bar.workspace_buttons[2]).emit("enter", 4.0, 10.0)
        GLib.timeout_add(BROWSE_CHECK_MS, step_browsing)
        return False

    def step_browsing() -> bool:
        say("the next button's preview shows at once while browsing", preview.showing == "2")
        bar.workspace_buttons[2].emit("clicked")
        say("a click hides the preview", not bar.tooltip.window.get_visible())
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
        GLib.timeout_add(QUIET_MS, item_tooltips(bar, state, finish))  # once the preview's browsing is over
        return False

    def finish() -> None:
        bar.close()
        loop.quit()

    GLib.timeout_add(MAPPED_MS, step_mapped)
    GLib.timeout_add_seconds(40, loop.quit)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
