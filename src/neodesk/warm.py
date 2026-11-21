"""The resident GTK process that hosts NeoDesk's surfaces (dock, launcher, overlays).

Starting Python, importing GTK and connecting to the compositor takes about a third of a second; keeping one
process ready makes every surface open within the launch budget, and the dock has to stay resident anyway.
Commands reach it over the ``warm`` socket (see ``neodesk.ipc``); each surface registers named handlers.
If the compositor goes away, GTK closes the display and the process exits so systemd starts a fresh one.
"""

import os
import signal
from collections.abc import Callable
from typing import TYPE_CHECKING, override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, GLibUnix, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import __version__, ipc, paths  # noqa: E402 - keeps first-party imports after the gi block

if TYPE_CHECKING:
    import socket

APP_ID = "org.neodesk.Warm"
SOCKET_NAME = ipc.WARM_SOCKET


class WarmHost(Gtk.Application):
    """The GTK application that owns the warm socket and dispatches requests to handlers."""

    def __init__(self) -> None:
        """Create the host with only the built-in ``ping`` handler."""
        # Single instance is enforced by the socket, not D-Bus.
        super().__init__(application_id=APP_ID, flags=Gio.ApplicationFlags.NON_UNIQUE)
        self.handlers: dict[str, ipc.Handler] = {"ping": self._ping}

    @staticmethod
    def _ping(_args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        return {"pid": os.getpid(), "version": __version__}

    def serve_connection(self, server: socket.socket) -> bool:
        """Answer one client; keeps the GLib watch installed."""
        ipc.answer_one(server, self.handlers)
        return True

    @override
    def do_activate(self) -> None:
        self.hold()  # resident: stay alive with no windows


def install_surfaces(host: WarmHost, xdg: paths.XdgDirs) -> None:
    """Create the resident surfaces and route their commands (needs a display)."""
    from neodesk.surfaces import Surfaces  # noqa: PLC0415 - surfaces load only inside the session

    host.handlers.update(Surfaces(xdg).handlers())


type Install = Callable[[WarmHost, paths.XdgDirs], None]


def serve(dirs: paths.XdgDirs | None = None, install: Install = install_surfaces) -> int:
    """Run the warm host until SIGTERM/SIGINT or until the display closes; returns the exit status.

    ``install`` creates the surfaces once the display is there (the UI tests install only the one they test).
    """
    xdg = dirs or paths.resolve()
    with ipc.listening(xdg.socket(SOCKET_NAME)) as server:
        return run(server, xdg, install)


def run(server: socket.socket, xdg: paths.XdgDirs, install: Install) -> int:
    """Answer the requests on the listening ``server`` with the surfaces ``install`` creates, until stopped.

    ``serve`` runs it on the warm socket; the native desktop process's Python helper (``neodesk.handover``) runs it on
    the socket the native process hands it.
    """
    host = WarmHost()
    GLib.io_add_watch(
        GLib.IOChannel.unix_new(server.fileno()),
        GLib.PRIORITY_DEFAULT,
        GLib.IOCondition.IN,
        lambda *_: host.serve_connection(server),
    )

    def stop() -> bool:
        host.quit()
        return False  # remove the signal source

    for signum in (signal.SIGTERM, signal.SIGINT):
        GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, signum, stop)
    display = Gdk.Display.get_default()
    if display is None:
        msg = "no Wayland display: the warm host must run inside the graphical session"
        raise RuntimeError(msg)
    display.connect("closed", lambda *_: host.quit())
    install(host, xdg)
    return host.run([])
