"""The bar surface: one per monitor, 30 px at the top, the owner's Waybar recreated.

Look (``~/.config/waybar/style.css``): DejaVu Sans 12 px; a rose gold gradient (#b76e79, #e0bfb8, #b76e79) with
#2b1a1e text; workspace buttons 0 8 px, #5c3a40, the active one white on rgba(43, 26, 30, 0.35); every other item
padded 0 10 px. Layout: workspaces on the left, the clock in the middle, Bluetooth, network, volume, battery and
the tray on the right.

Hovering an item shows Waybar's tooltip for it (tooltip.py): none on the clock (``"tooltip": false``) or on
Bluetooth (its default tooltip is empty), the text on the network item, the output's name on the volume item and the
time estimate on the battery item (text.py).

An item with a command configured runs it, as Waybar's ``on-click`` (or ``on-click-right``) did, with
``DROPDOWN_ANCHOR`` set to where the item is so a flyout program can hang from it. Without one, a left click opens
the item's flyout built into the bar (bars.py).
"""

import datetime as dt
import functools
import os
from collections.abc import Callable
from dataclasses import dataclass, field

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config, launching  # noqa: E402
from neodesk.bar import sources, text, thumbnails, tooltip, tray  # noqa: E402
from neodesk.bar.flyouts.frame import Anchor  # noqa: E402
from neodesk.bar.label import BarLabel  # noqa: E402
from neodesk.ui import layer_shell  # noqa: E402

HEIGHT_PX = 30
NAMESPACE = "neodesk-bar"
LEFT_BUTTON, RIGHT_BUTTON = 1, 3
SHELL = "/bin/sh"
ANCHOR_ENV = "DROPDOWN_ANCHOR"  # read by the flyouts' dropdown.py: "x,width,bar_width" of the clicked item
DROPPED_ENV = ("LD_PRELOAD",)  # NeoDesk's own preload must not reach the commands it starts
CSS = """
window.neodesk-bar { background: linear-gradient(90deg, #b76e79, #e0bfb8, #b76e79); color: #2b1a1e; }
window.neodesk-bar label { font-family: "DejaVu Sans"; font-size: 12px; }
window.neodesk-bar .workspaces button {
  padding: 0 8px; color: #5c3a40; background: transparent; border: none; box-shadow: none; outline: none;
  text-shadow: none; min-height: 0;
  min-width: 16px; border-radius: 5px;  /* what GTK 3's theme gave Waybar's buttons: 32 px wide, rounded */
}
window.neodesk-bar .workspaces button.active { color: #ffffff; background: rgba(43, 26, 30, 0.35); }
window.neodesk-bar .item { padding: 0 10px; }
"""


@dataclass(frozen=True)
class Commands:
    """What clicking each item runs (empty: the built-in flyout, where the item has one), from ``[bar]``."""

    left: dict[str, str]
    right: dict[str, str]

    @classmethod
    def of(cls, settings: config.BarConfig) -> Commands:
        """The commands configured in ``settings``."""
        return cls(
            left={
                "clock": settings.clock_click,
                "bluetooth": settings.bluetooth_click,
                "network": settings.network_click,
                "volume": settings.volume_click,
                "battery": settings.battery_click,
            },
            right={"bluetooth": settings.bluetooth_right_click, "network": settings.network_right_click},
        )


def run_command(command: str, anchor: str) -> None:
    """Run a configured ``on-click`` command through ``sh -c`` (as Waybar did), with the item's place.

    It runs in its own systemd scope (``launching.spawn``), so a terminal opened from the bar stays open when the
    bar restarts.
    """
    env = {k: v for k, v in os.environ.items() if k not in DROPPED_ENV} | {ANCHOR_ENV: anchor}
    launching.spawn([SHELL, "-c", command], env)


@dataclass(frozen=True)
class Wiring:
    """What a bar's items do: their click commands, switching workspaces, and the hover thumbnails."""

    commands: Commands
    switch_to: Callable[[int], None]
    run: Callable[[str, str], None] = run_command
    previews: thumbnails.Store | None = None
    flyout: Callable[[str, Anchor], bool] | None = None  # opens an item's built-in flyout; False: it has none
    browse: tooltip.Browse = field(default_factory=tooltip.Browse)  # GTK 3's tooltip browsing, shared by the bars


@dataclass
class State:
    """Everything the bars show, shared by every monitor's bar."""

    workspaces: sources.Workspaces
    now: dt.datetime
    bluetooth: text.BluetoothState | None
    network: text.NetworkState
    volume: text.VolumeState | None
    battery: text.BatteryState | None
    output: str = ""  # the default output's description ("" without one)


def tooltips(state: State) -> dict[str, str]:
    """Each item's tooltip, as Waybar's ("": none)."""
    return {
        "clock": "",  # "tooltip": false
        "bluetooth": "",  # no tooltip-format: Waybar's default is empty
        "network": text.network_tooltip(state.network),
        "volume": text.volume_tooltip(state.output),
        "battery": text.battery_tooltip(state.battery),
    }


class Bar:
    """One monitor's bar."""

    def __init__(self, monitor: Gdk.Monitor, connector: str, wiring: Wiring) -> None:
        """A bar for ``monitor`` (named ``connector``, e.g. eDP-1), doing what ``wiring`` says."""
        self.connector, self.commands, self.run = connector, wiring.commands, wiring.run
        self.switch_to, self.flyout, self.monitor = wiring.switch_to, wiring.flyout, monitor
        self.window = Gtk.Window(title="Bar", decorated=False)
        self.window.add_css_class(NAMESPACE)
        self.window.set_default_size(-1, HEIGHT_PX)
        layer_shell.init(self.window, NAMESPACE, layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
        layer_shell.anchor(self.window, {layer_shell.Edge.TOP, layer_shell.Edge.LEFT, layer_shell.Edge.RIGHT})
        layer_shell.reserve_space(self.window)
        layer_shell.set_monitor(self.window, monitor)
        self.workspace_box = Gtk.Box(css_classes=["workspaces"])
        self.tooltip = tooltip.Tooltip(monitor, self.window, wiring.browse)
        self.tips: dict[str, str] = {}
        self.items: dict[str, BarLabel] = {}
        right = Gtk.Box()
        for name in ("bluetooth", "network", "volume", "battery"):
            right.append(self._item(name))
        self.tray = Gtk.Box(css_classes=["item", "tray"], spacing=tray.SPACING_PX)
        right.append(self.tray)
        layout = Gtk.CenterBox(height_request=HEIGHT_PX)
        layout.set_start_widget(self.workspace_box)
        layout.set_center_widget(self._item("clock"))
        layout.set_end_widget(right)
        self.window.set_child(layout)
        self.workspace_buttons: dict[int, Gtk.Button] = {}
        self.preview = thumbnails.Preview(wiring.previews, self.tooltip) if wiring.previews else None

    def _item(self, name: str) -> BarLabel:
        item = BarLabel(css_classes=["item", name])
        click = Gtk.GestureClick(button=0)
        click.connect("pressed", lambda gesture, *_: self._clicked(name, item, gesture.get_current_button()))
        item.add_controller(click)
        motion = Gtk.EventControllerMotion()
        motion.connect("enter", lambda _m, x, _y: self.tooltip.hover(item, x, lambda: self._tip(name)))
        motion.connect("motion", lambda _m, x, _y: self.tooltip.hover(item, x, lambda: self._tip(name)))
        motion.connect("leave", lambda *_: self.tooltip.leave(item))
        item.add_controller(motion)
        self.items[name] = item
        return item

    def _tip(self, name: str) -> Gtk.Widget | None:
        return self.tooltip.text(self.tips.get(name, ""))

    def _clicked(self, name: str, item: Gtk.Widget, button: int) -> None:
        self.tooltip.hide()  # a press hides the tooltip, as it hid Waybar's
        commands = (
            self.commands.left if button == LEFT_BUTTON else self.commands.right if button == RIGHT_BUTTON else {}
        )
        command = commands.get(name, "")
        if command:  # a configured command takes the place of the built-in flyout, as Waybar's on-click did
            self.run(command, self.anchor(item))
        elif button == LEFT_BUTTON and self.flyout is not None:
            self.flyout(name, self.place(item))

    def place(self, widget: Gtk.Widget) -> Anchor:
        """Where ``widget`` is, for a flyout to hang from it."""
        ok, bounds = widget.compute_bounds(self.window)
        x, width = (round(bounds.get_x()), round(bounds.get_width())) if ok else (0, 0)
        return Anchor(self.monitor, x, width, self.window.get_width())

    def anchor(self, widget: Gtk.Widget) -> str:
        """Where ``widget`` is on the bar: "x,width,bar_width" (what the flyouts read from Waybar before)."""
        ok, bounds = widget.compute_bounds(self.window)
        x, width = (round(bounds.get_x()), round(bounds.get_width())) if ok else (0, 0)
        return f"{x},{width},{self.window.get_width()}"

    def show(self) -> None:
        """Put the bar on screen."""
        self.window.present()

    def close(self) -> None:
        """Take the bar away (its monitor went away)."""
        if self.preview is not None:
            self.preview.close()
        self.tooltip.close()
        self.window.destroy()

    def update(self, state: State) -> None:
        """Show ``state``."""
        self._update_workspaces(state.workspaces)
        self._set("clock", text.clock(state.now))
        self._set("bluetooth", text.bluetooth(state.bluetooth))
        self._set("network", text.network(state.network))
        self._set("volume", text.volume(state.volume))
        self._set("battery", text.battery(state.battery))
        tips, self.tips = self.tips, tooltips(state)
        for name, shown in self.tips.items():
            if shown != tips.get(name):
                self.tooltip.refresh(self.items[name], functools.partial(self._tip, name))

    def _set(self, name: str, shown: str) -> None:
        item = self.items[name]
        item.set_label(shown)  # names itself for screen readers; nothing is redone when the text is the same
        item.set_visible(bool(shown))

    def _switch(self, number: int) -> None:
        self.tooltip.hide()  # a click hides a tooltip, as it hid Waybar's
        self.switch_to(number)

    def _hover_preview(self, button: Gtk.Button, name: str) -> None:
        if self.preview is None:
            return
        preview = self.preview
        motion = Gtk.EventControllerMotion()
        motion.connect("enter", lambda _m, x, _y: preview.hover(name, button, x))
        motion.connect("motion", lambda _m, x, _y: preview.hover(name, button, x))
        motion.connect("leave", lambda *_: self.tooltip.leave(button))
        button.add_controller(motion)

    def _update_workspaces(self, workspaces: sources.Workspaces) -> None:
        wanted = workspaces.on(self.connector)
        if [w.id for w in wanted] != list(self.workspace_buttons):
            while (child := self.workspace_box.get_first_child()) is not None:
                self.workspace_box.remove(child)
            self.workspace_buttons = {}
            for workspace in wanted:
                button = Gtk.Button(child=BarLabel(workspace.name), focus_on_click=False)
                button.connect("clicked", lambda _b, number=workspace.id: self._switch(number))
                self._hover_preview(button, workspace.name)
                self.workspace_box.append(button)
                self.workspace_buttons[workspace.id] = button
        active = workspaces.active.get(self.connector)
        for number, button in self.workspace_buttons.items():
            if number == active:
                button.add_css_class("active")
            else:
                button.remove_css_class("active")


def install_css(display: Gdk.Display) -> Gtk.CssProvider:
    """The bar's look, and its tooltips' (above NeoDesk's theme, which styles buttons for its glass panels)."""
    tooltip.install_css(display)
    provider = Gtk.CssProvider()
    provider.load_from_string(CSS)
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
    return provider
