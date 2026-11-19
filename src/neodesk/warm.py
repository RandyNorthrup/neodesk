"""The resident GTK process that hosts NeoDesk's surfaces (dock, launcher, overlays).

Starting Python, importing GTK and connecting to the compositor takes about a third of a second; keeping one
process ready makes every surface open within the launch budget, and the dock has to stay resident anyway.
Commands reach it over the ``warm`` socket (see ``neodesk.ipc``); each surface registers named handlers.
If the compositor goes away, GTK closes the display and the process exits so systemd starts a fresh one.
"""

import contextlib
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
SOCKET_NAME = "warm"
CLIENT_TIMEOUT_S = 1.0

type Handler = Callable[[dict[str, ipc.JsonValue]], ipc.JsonValue]


class WarmHost(Gtk.Application):
    """The GTK application that owns the warm socket and dispatches requests to handlers."""

    def __init__(self) -> None:
        """Create the host with only the built-in ``ping`` handler."""
        # Single instance is enforced by the socket, not D-Bus.
        super().__init__(application_id=APP_ID, flags=Gio.ApplicationFlags.NON_UNIQUE)
        self.handlers: dict[str, Handler] = {"ping": self._ping}

    @staticmethod
    def _ping(_args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        return {"pid": os.getpid(), "version": __version__}

    def dispatch(self, raw: dict[str, ipc.JsonValue]) -> bytes:
        """The framed reply for one decoded request."""
        try:
            request = ipc.parse_request(raw)
        except ipc.ProtocolError as err:
            return ipc.reply_error(str(err))
        handler = self.handlers.get(request.cmd)
        if handler is None:
            return ipc.reply_error(f"unknown command {request.cmd!r}")
        try:
            return ipc.reply_ok(handler(request.args))
        except (ValueError, LookupError, OSError) as err:
            return ipc.reply_error(f"{request.cmd}: {err}")

    def serve_connection(self, server: socket.socket) -> bool:
        """Accept one client, answer its request; keeps the GLib watch installed."""
        conn, _ = server.accept()
        with conn:
            conn.settimeout(CLIENT_TIMEOUT_S)
            try:
                reply = self.dispatch(ipc.receive(conn))
            except (ipc.ProtocolError, OSError) as err:
                reply = ipc.reply_error(str(err))
            with contextlib.suppress(OSError):  # the client gave up waiting; nothing else to tell it
                conn.sendall(reply)
        return True

    @override
    def do_activate(self) -> None:
        self.hold()  # resident: stay alive with no windows


def serve(dirs: paths.XdgDirs | None = None) -> int:
    """Run the warm host until SIGTERM/SIGINT or until the display closes; returns the exit status."""
    xdg = dirs or paths.resolve()
    host = WarmHost()
    with ipc.listening(xdg.socket(SOCKET_NAME)) as server:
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
        return host.run([])
