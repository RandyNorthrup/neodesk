"""``neodesk bar``: the bar in a process of its own, as Waybar was (started by neodesk-bar.service).

A process of its own, as Waybar was: a problem in the bar never takes the dock and menus with it, and programs
started from the bar keep running when it restarts (they run in scopes of their own).
"""

import logging
import signal
from collections.abc import Callable
from pathlib import Path

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("GLibUnix", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, GLibUnix, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config, config_watch, paths  # noqa: E402
from neodesk.bar import bars, sources, theming  # noqa: E402
from neodesk.settings.backends import network as net  # noqa: E402
from neodesk.theme import model  # noqa: E402

log = logging.getLogger(__name__)


class Reload:
    """Follows the config file: ``[bar]`` and the theme apply at once, and turning the bar off ends it (as at start)."""

    def __init__(self, path: Path, apply: Callable[[config.Config], None], stop: Callable[[], None]) -> None:
        """Watch ``path``; ``apply`` gets the new settings, ``stop`` ends the bar."""
        self.apply, self.stop = apply, stop
        self.follow = config_watch.Follow(path, self._changed, "the bar")

    def _changed(self, settings: config.Config) -> None:
        if settings.bar.enabled:
            self.apply(settings)
        else:
            self.stop()


def feeds() -> bars.Feeds:
    """The bar's sources on this machine (None where a service is missing, e.g. no NetworkManager)."""
    try:
        client = net.NM.Client.new(None)
    except GLib.Error:
        client = None
    folder = sources.hyprland_dir()
    return bars.Feeds(
        hyprland=sources.Hyprland(folder) if folder is not None and folder.is_dir() else None,
        network=client,
        system_bus=_bus(Gio.BusType.SYSTEM),
        session_bus=_bus(Gio.BusType.SESSION),
    )


def _bus(kind: Gio.BusType) -> Gio.DBusConnection | None:
    try:
        return Gio.bus_get_sync(kind)
    except GLib.Error:
        return None


def serve(dirs: paths.XdgDirs, settings: config.Config) -> int:
    """Show the bar on every monitor until SIGTERM/SIGINT or until the compositor goes away."""
    Gtk.init()
    display = Gdk.Display.get_default()
    if display is None:
        log.error("no Wayland display: the bar must run inside the graphical session")
        return 1
    theming.use(model.builtin(settings.appearance.theme))
    shown = bars.Bars(settings.bar, display, feeds(), dirs.home)
    shown.show()
    loop = GLib.MainLoop()

    def apply(changed: config.Config) -> None:
        theming.use(model.builtin(changed.appearance.theme))
        shown.apply_settings(changed.bar)

    reload = Reload(dirs.config_file, apply, loop.quit)

    def stop() -> bool:
        loop.quit()
        return False

    for signum in (signal.SIGTERM, signal.SIGINT):
        GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, signum, stop)
    display.connect("closed", lambda *_: loop.quit())
    loop.run()
    reload.follow.monitor.cancel()
    return 0
