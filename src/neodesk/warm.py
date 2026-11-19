"""The resident GTK process that hosts NeoDesk's surfaces (dock, launcher, overlays).

Starting Python, importing GTK and connecting to the compositor takes about a third of a second; keeping one
process ready makes every surface open within the launch budget, and the dock has to stay resident anyway.
Commands reach it over the ``warm`` socket (see ``neodesk.ipc``); each surface registers named handlers.
If the compositor goes away, GTK closes the display and the process exits so systemd starts a fresh one.
"""

import os
import signal
from typing import TYPE_CHECKING, override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, GLibUnix, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import __version__, config, ipc, paths  # noqa: E402 - keeps first-party imports after the gi block

if TYPE_CHECKING:
    import socket

APP_ID = "org.neodesk.Warm"
SOCKET_NAME = "warm"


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
    from neodesk.compositor.hyprland import Hyprland  # noqa: PLC0415 - surfaces load only inside the session
    from neodesk.launcher.window import Environment, Launcher  # noqa: PLC0415
    from neodesk.theme import model  # noqa: PLC0415
    from neodesk.ui.style import Stylesheet  # noqa: PLC0415

    cfg = config.load(xdg.config_file)
    stylesheet = Stylesheet(model.builtin(cfg.appearance.theme))
    launcher = Launcher(Environment(xdg, cfg.search, Hyprland()))

    def restyle(args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        key = args.get("theme")
        if not isinstance(key, str):
            msg = "theme: expected a theme name"
            raise ValueError(msg)  # noqa: TRY004 - a bad request argument; ipc.dispatch reports ValueErrors
        try:
            stylesheet.use(model.builtin(key))
        except model.ThemeError as err:
            raise ValueError(str(err)) from err
        return {"theme": key}

    host.handlers["theme"] = restyle

    from neodesk import desktop_entries, launching  # noqa: PLC0415
    from neodesk.all_apps.window import AllApps  # noqa: PLC0415
    from neodesk.dock.window import Dock, resolve_pins  # noqa: PLC0415

    reduced = cfg.appearance.animations != "full"

    def open_all_apps() -> None:
        all_apps.open()  # defined just below; called only after start-up

    def pins_changed(pinned: tuple[str, ...]) -> None:
        settings = config.with_value(cfg, "dock", "pinned", pinned).dock
        dock.set_pins(resolve_pins(settings, desktop_entries.installed()))

    dock = Dock(stylesheet.theme, cfg.dock, reduced, launching.launch_app, open_all_apps)
    all_apps = AllApps(xdg, on_pins_changed=pins_changed)
    dock.set_pins(resolve_pins(cfg.dock, desktop_entries.installed()))
    dock.show()

    def dock_request(args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        action = args.get("action")
        if action == "wake":
            dock.wake()
        elif action == "toggle":
            dock.toggle()
        else:
            msg = f"dock: unknown action {action!r} (wake, toggle)"
            raise ValueError(msg)
        return {"open": dock.is_open}

    host.handlers["dock"] = dock_request
    host.handlers["all-apps"] = lambda _args: {"open": all_apps.toggle()}

    def toggle_launcher(args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        query = args.get("query", "")
        return {"open": launcher.toggle(query if isinstance(query, str) else "")}

    host.handlers["launcher"] = toggle_launcher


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
        install_surfaces(host, xdg)
        return host.run([])
