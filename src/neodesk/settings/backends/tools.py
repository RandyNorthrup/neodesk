"""Running the desktop's command-line tools (wpctl, pactl, systemctl, hyprctl…) for Settings backends."""

import shutil
import subprocess
from collections.abc import Callable, Sequence

from neodesk.settings.controls import SettingError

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
