"""Running the desktop's command-line tools (wpctl, pactl, systemctl, hyprctl…) for Settings backends."""

import shutil
import subprocess
from collections.abc import Callable, Sequence

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

TOOL_TIMEOUT_S = 5.0

type Runner = Callable[[Sequence[str]], str]


def run_tool(args: Sequence[str]) -> str:
    """Run a tool by name with separate arguments and return its output; any failure becomes a SettingError."""
    tool = shutil.which(args[0])
    if tool is None:
        msg = f"{args[0]} is not installed"
        raise SettingError(msg)
    try:
        proc = subprocess.run(  # noqa: S603 - a named tool with separate arguments, never a shell
            [tool, *args[1:]], capture_output=True, text=True, timeout=TOOL_TIMEOUT_S, check=False
        )
    except subprocess.TimeoutExpired as err:
        msg = f"{args[0]} did not answer"
        raise SettingError(msg) from err
    if proc.returncode != 0:
        msg = f"{args[0]} failed: {proc.stderr.strip() or proc.stdout.strip()}"
        raise SettingError(msg)
    return proc.stdout


def follow_lines(argv: Sequence[str], on_line: Callable[[str], None]) -> Gio.Subprocess | None:
    """Run ``argv`` and call ``on_line`` with each line it prints; None when the program is missing.

    The program is started under ``setpriv --pdeathsig TERM``, so it ends when this process ends, however that
    happens: a ``pactl subscribe`` left behind by every restart of the warm host had piled up to 28.
    """
    tool, setpriv = shutil.which(argv[0]), shutil.which("setpriv")
    if tool is None or setpriv is None:
        return None
    process = Gio.Subprocess.new(
        [setpriv, "--pdeathsig", "TERM", "--", tool, *argv[1:]], Gio.SubprocessFlags.STDOUT_PIPE
    )
    pipe = process.get_stdout_pipe()
    if pipe is None:  # always set with STDOUT_PIPE
        return process
    lines = Gio.DataInputStream.new(pipe)

    def read_next() -> None:
        lines.read_line_async(GLib.PRIORITY_DEFAULT, None, got)

    def got(stream: Gio.DataInputStream, result: Gio.AsyncResult) -> None:
        try:
            line, _length = stream.read_line_finish_utf8(result)
        except GLib.Error:
            return
        if line is None:  # the program ended
            return
        on_line(line)
        read_next()

    read_next()
    return process
