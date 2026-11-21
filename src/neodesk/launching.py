"""Opening things the way the desktop expects.

Apps and files start in their own systemd scope with the defaults from mimeapps.list; files can be revealed in
the file manager; text can be copied.

Every command is a fixed argument list; nothing typed by the user is ever passed to a shell.
"""

import shutil
import subprocess
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

SYSTEMD_RUN = ("systemd-run", "--user", "--scope", "--slice=app.slice", "--collect", "--quiet", "--")
DBUS_TIMEOUT_MS = 5000
COPY_TIMEOUT_S = 3

type Spawner = Callable[[Sequence[str]], None]


def spawn(argv: Sequence[str], env: Mapping[str, str] | None = None) -> None:
    """Start ``argv`` in its own systemd scope under app.slice (as GNOME does), detached from NeoDesk.

    In its own scope the program lives on when NeoDesk (or the bar) restarts: a service's own processes are stopped
    with it. GIO collects the process the moment it ends, so none is ever left behind as a zombie. ``env`` replaces
    the environment (None: NeoDesk's own).
    """
    launcher = Gio.SubprocessLauncher.new(Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE)
    if env is not None:
        launcher.set_environ([f"{key}={value}" for key, value in env.items()])
    try:
        process = launcher.spawnv([*SYSTEMD_RUN, *argv])
    except GLib.Error as error:
        raise OSError(error.message) from error
    process.wait_async(None, None)  # holds the process until it ends; GIO reaps it then


def launch_app(desktop_file: str, run: Spawner = spawn, *, files: Sequence[str] = ()) -> None:
    """Start the app described by ``desktop_file`` (on ``files``, if given)."""
    run(["gio", "launch", desktop_file, *files])


def open_target(target: str, run: Spawner = spawn) -> None:
    """Open a path or URL with its default application."""
    run(["gio", "open", target])


def copy_text(text: str) -> None:
    """Put ``text`` on the clipboard (OSError when wl-clipboard is not installed)."""
    wl_copy = shutil.which("wl-copy")
    if wl_copy is None:
        msg = "wl-copy is not installed (pacman -S wl-clipboard)"
        raise FileNotFoundError(msg)
    subprocess.run([wl_copy, "--", text], check=False, timeout=COPY_TIMEOUT_S)  # noqa: S603 - text is one argument


def reveal(path: str, run: Spawner = spawn) -> None:
    """Show ``path`` selected in the file manager (org.freedesktop.FileManager1), else open its folder."""
    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        bus.call_sync(
            "org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1",
            "ShowItems",
            GLib.Variant("(ass)", ([Gio.File.new_for_path(path).get_uri()], "")),
            None,
            Gio.DBusCallFlags.NONE,
            DBUS_TIMEOUT_MS,
            None,
        )
    except GLib.Error:
        open_target(str(Path(path).parent), run)
