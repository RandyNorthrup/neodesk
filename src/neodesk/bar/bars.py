"""Every monitor's bar, fed from one set of sources."""

import datetime as dt
import logging
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Protocol

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
from gi.repository import Gdk, Gio  # noqa: E402 - must follow gi.require_version

from neodesk import config, keep_awake, paths  # noqa: E402
from neodesk.bar import audio, bluez, power, sources, text, thumbnails, timedate, tray, traymenu, window  # noqa: E402
from neodesk.bar.flyouts import battery, bluetooth, clock, network, sound  # noqa: E402
from neodesk.bar.flyouts.frame import Anchor  # noqa: E402
from neodesk.bar.notify import Notifier  # noqa: E402
from neodesk.settings.backends.network import NMClient  # noqa: E402

log = logging.getLogger(__name__)
type Flyout = (
    clock.ClockFlyout | sound.SoundFlyout | battery.BatteryFlyout | bluetooth.BluetoothFlyout | network.NetworkFlyout
)
NO_WORKSPACES = sources.Workspaces((), {})
FLYOUT_ITEMS = frozenset({"clock", "volume", "battery", "bluetooth", "network"})


class Closable(Protocol):
    """A flyout, menu or follow-up on screen."""

    @property
    def is_open(self) -> bool:
        """Whether it is on screen."""
        ...

    def close(self) -> None:
        """Take it away."""
        ...


@dataclass(frozen=True)
class Feeds:
    """Where the bar's state comes from (None: not available here, e.g. no Bluetooth adapter)."""

    hyprland: sources.Hyprland | None
    network: NMClient | None
    system_bus: Gio.DBusConnection | None
    session_bus: Gio.DBusConnection | None


class Bars:
    """Keeps one bar on every monitor and all of them up to date."""

    def __init__(self, settings: config.BarConfig, display: Gdk.Display, feeds: Feeds, home: Path) -> None:
        """Read everything once and start following changes (nothing is shown until ``show``)."""
        self.settings, self.display, self.home = settings, display, home
        hyprland, network = feeds.hyprland, feeds.network
        self.hyprland, self.network = hyprland, network
        self.bluez = bluez.BlueZ(feeds.system_bus, feeds.session_bus)
        self.timedate = timedate.TimeDate(feeds.system_bus)
        self.network_notify = Notifier(feeds.session_bus, "networkmanager-dmenu")  # as its notify-send did
        window.install_css(display)
        self.bars: dict[str, window.Bar] = {}
        self.state = window.State(
            workspaces=self._workspaces(),
            now=dt.datetime.now().astimezone(),
            bluetooth=None,  # known once BlueZ has answered
            network=sources.network_state(network),
            volume=None,
            battery=sources.battery(),
        )
        self.tray = tray.Tray(feeds.session_bus)
        traymenu.install_css(display)
        self.previews: thumbnails.Store | None = None
        if hyprland is not None:
            thumbnails.install_css(display)
            self.previews = thumbnails.Store(
                hyprland, thumbnails.options_of(settings, home), scale=self._sharpest_scale(display)
            )
            self.previews.start()
        self.volume = audio.Audio(self._volume_changed)
        if hyprland is not None:
            hyprland.watch(self._workspaces_changed)
        sources.watch_minutes(self._minute)
        self.bluez.listeners.append(self._bluetooth_changed)
        sources.watch_network(network, self._network_changed)
        sources.watch_battery(self._battery_changed, feeds.system_bus)
        self.power = power.Power(feeds.system_bus)
        self.keep_awake = keep_awake.KeepAwake(feeds.session_bus, *keep_awake.files(paths.resolve()))
        self.flyout: Flyout | None = None
        self.flyout_item: str | None = None
        self.wiring = window.Wiring(
            window.Commands.of(settings), self._switch_to, previews=self.previews, flyout=self._open_flyout
        )
        self._waiting: set[Gdk.Monitor] = set()
        self.monitors = display.get_monitors()
        self.monitors.connect("items-changed", lambda *_: self.sync())

    @staticmethod
    def _sharpest_scale(display: Gdk.Display) -> int:
        monitors = display.get_monitors()
        scales = [m.get_scale_factor() for m in monitors]
        return max(scales, default=1)

    def _workspaces(self) -> sources.Workspaces:
        if self.hyprland is None:
            return NO_WORKSPACES
        try:
            return self.hyprland.workspaces()
        except OSError:
            log.exception("could not ask Hyprland for its workspaces")
            return NO_WORKSPACES

    def show(self) -> None:
        """Put a bar on every monitor."""
        self.sync()

    def sync(self) -> None:
        """One bar per monitor: add bars for new monitors, drop those of monitors that went away."""
        present = {}
        for index in range(self.monitors.get_n_items()):
            monitor = self.monitors.get_item(index)
            if not isinstance(monitor, Gdk.Monitor):
                continue
            connector = monitor.get_connector()
            if connector:
                present[connector] = monitor
            elif monitor not in self._waiting:  # GTK lists a new monitor before it knows its name: wait for it
                self._waiting.add(monitor)
                monitor.connect("notify::connector", self._named)
        for name in set(self.bars) - set(present):
            self.bars.pop(name).close()
        for name, monitor in present.items():
            if name not in self.bars:
                bar = window.Bar(monitor, name, self.wiring)
                bar.update(self.state)
                self.tray.widgets(bar.tray)
                bar.show()
                self.bars[name] = bar

    def _named(self, monitor: Gdk.Monitor, _pspec: object) -> None:
        self._waiting.discard(monitor)
        self.sync()

    def apply_settings(self, settings: config.BarConfig) -> None:
        """New ``[bar]`` settings, at once: the click commands and the thumbnails (the items and look are fixed)."""
        self.settings = settings
        commands = window.Commands.of(settings)
        self.wiring = replace(self.wiring, commands=commands)
        for bar in self.bars.values():
            bar.commands = commands
        if self.previews is not None:
            self.previews.use(thumbnails.options_of(settings, self.home))

    def _open_flyout(self, item: str, anchor: Anchor) -> bool:
        """Open ``item``'s built-in flyout under it, or close it when it is already open; False when it has none.

        As Waybar's menus did: a second click on the item closes its flyout, a click on another item swaps them.
        """
        if item not in FLYOUT_ITEMS or (item == "network" and self.network is None):
            return False
        was_open = self.open_item()
        self.close_flyout()
        if was_open == item:
            return True
        if item == "clock":
            self.flyout = clock.ClockFlyout(self.timedate, anchor)
        elif item == "volume":
            self.flyout = sound.SoundFlyout(self.volume, anchor)
        elif item == "battery":
            self.flyout = battery.BatteryFlyout(self.power, self.keep_awake, anchor)
        elif item == "bluetooth":
            self.flyout = bluetooth.BluetoothFlyout(self.bluez, anchor)
        else:
            self.flyout = network.NetworkFlyout(self.network, anchor, self.network_notify)
        self.flyout_item = item
        self.flyout.open()
        return True

    def _menus(self) -> list[Closable]:
        """What the open flyout has on screen: itself, or its menu and any follow-up (which device to forget...)."""
        if self.flyout is None:
            return []
        if isinstance(self.flyout, clock.ClockFlyout):
            return [self.flyout]
        if isinstance(self.flyout, network.NetworkFlyout):
            return list(self.flyout.menus())
        follow_up = getattr(self.flyout, "follow_up", None)
        return [self.flyout.menu] + ([follow_up] if follow_up is not None else [])

    def open_item(self) -> str | None:
        """The item whose flyout (or a follow-up of it) is on screen."""
        return self.flyout_item if any(m.is_open for m in self._menus()) else None

    def close_flyout(self) -> None:
        """Close the open flyout and its follow-ups."""
        if isinstance(self.flyout, network.NetworkFlyout):
            self.flyout.close()
            return
        for menu in self._menus():
            menu.close()

    def _switch_to(self, workspace: int) -> None:
        if self.hyprland is not None:
            self.hyprland.switch_to(workspace)

    def _refresh(self) -> None:
        for bar in self.bars.values():
            bar.update(self.state)

    def _workspaces_changed(self) -> None:
        self.state.workspaces = self._workspaces()
        self._refresh()

    def _minute(self) -> None:
        self.state.now = dt.datetime.now().astimezone()
        self._refresh()

    def _bluetooth_changed(self) -> None:
        self.state.bluetooth = self.bluez.state()
        self._refresh()

    def _network_changed(self) -> None:
        self.state.network = sources.network_state(self.network)
        self._refresh()

    def _volume_changed(self) -> None:
        self.state.volume = self.volume.state
        output = self.volume.default(audio.SINK)
        self.state.output = output.description if output is not None else ""
        self._refresh()

    def _battery_changed(self) -> None:
        self.state.battery = sources.battery()
        self._refresh()


def state_example() -> window.State:
    """A fixed state for previews and tests: what the owner's bar showed on 2026-11-20."""
    workspaces = sources.Workspaces(
        (sources.Workspace(1, "1", "HEADLESS-1"), sources.Workspace(2, "2", "HEADLESS-1")), {"HEADLESS-1": 2}
    )
    return window.State(
        workspaces=workspaces,
        now=dt.datetime(2026, 11, 20, 9, 14, tzinfo=dt.UTC),
        bluetooth=text.BluetoothState(powered=True),
        network=text.NetworkState(text.Link.WIFI, "Wireless"),
        volume=text.VolumeState(40, muted=False),
        battery=text.BatteryState(100, text.Power.FULL),
        output="Built-in Audio Analog Stereo",
    )
