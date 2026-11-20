"""``neodesk bar``: the bar in a process of its own, as Waybar was (started by neodesk-bar.service).

A process of its own because the bar draws text the way GTK 3 did (``bars.text_like_waybar``), a setting that
holds for a whole process, and so that a problem in the bar never takes the dock and menus with it.
"""

import logging
import signal

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("GLibUnix", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, GLibUnix, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config, paths  # noqa: E402
from neodesk.bar import bars, sources  # noqa: E402
from neodesk.settings.backends import bluetooth as bt  # noqa: E402
from neodesk.settings.backends import network as net  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui.style import Stylesheet  # noqa: E402

log = logging.getLogger(__name__)


def feeds() -> bars.Feeds:
    """The bar's sources on this machine (None where a service is missing, e.g. no Bluetooth)."""
    try:
        bluetooth: bt.Bluetooth | None = bt.Bluetooth()
    except GLib.Error:
        bluetooth = None
    try:
        client = net.NM.Client.new(None)
    except GLib.Error:
        client = None
    try:
        session: Gio.DBusConnection | None = Gio.bus_get_sync(Gio.BusType.SESSION)
    except GLib.Error:
        session = None
    folder = sources.hyprland_dir()
    return bars.Feeds(
        hyprland=sources.Hyprland(folder) if folder is not None and folder.is_dir() else None,
        bluetooth=bluetooth,
        network=client,
        system_bus=bluetooth.bus if bluetooth is not None else None,
        session_bus=session,
    )


def serve(dirs: paths.XdgDirs, settings: config.Config) -> int:
    """Show the bar on every monitor until SIGTERM/SIGINT or until the compositor goes away."""
    Gtk.init()
    display = Gdk.Display.get_default()
    if display is None:
        log.error("no Wayland display: the bar must run inside the graphical session")
        return 1
    bars.text_like_waybar(display)
    Stylesheet(model.builtin(settings.appearance.theme), settings.appearance)  # the tray menus' glass
    shown = bars.Bars(settings.bar, display, feeds(), dirs.home)
    shown.show()
    loop = GLib.MainLoop()

    def stop() -> bool:
        loop.quit()
        return False

    for signum in (signal.SIGTERM, signal.SIGINT):
        GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, signum, stop)
    display.connect("closed", lambda *_: loop.quit())
    loop.run()
    return 0
