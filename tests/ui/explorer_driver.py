"""Drive File Explorer (``neodesk-explorer``) from outside, as a user and the desktop do.

A scenario starts the binary in the headless compositor with a private home holding a fixture tree, a private
session bus and accessibility bus (``tests/ui/shell_driver.py``'s session), then uses only what is outside the
process: its socket's requests, ``org.freedesktop.FileManager1`` on the private bus, simulated keys and pointer, its
accessibility tree, the screen and the files.
"""

import contextlib
import os
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

from neodesk import ipc
from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import Shell, wait_for

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

BINARY = Path(os.environ.get("NEODESK_EXPLORER", cargo_target.debug() / "neodesk-explorer"))
SOCKET = "neodesk-explorer.sock"
SYSTEM_DATA = "/usr/share"
REQUEST_TIMEOUT_S = 10.0
GDBUS_TIMEOUT_S = 10.0
FIXTURE = {
    "Documents/report.txt": "quarterly report\n",
    "Documents/notes.md": "# notes\n",
    "Documents/Projects/plan.txt": "plan\n",
    "Music/song.ogg": "",
    "Pictures/photo.png": "",
    ".bashrc": "# dot file\n",
}


@dataclass
class Explorer:
    """A running File Explorer and its session."""

    shell: Shell

    @property
    def home(self) -> Path:
        """The private home."""
        return self.shell.home

    @property
    def socket(self) -> Path:
        """File Explorer's socket."""
        return self.shell.session.runtime_dir / SOCKET

    def request(self, cmd: str, **args: ipc.JsonValue) -> ipc.JsonValue:
        """Send a request to File Explorer's socket; returns its result."""
        return ipc.call(self.socket, ipc.Request(cmd, args), timeout=REQUEST_TIMEOUT_S)

    def answers(self) -> bool:
        """Whether the process serves its socket."""
        try:
            return self.request("ping") is not None
        except OSError:
            return False

    def open(self, *paths: str) -> None:
        """What ``neodesk explorer PATH…`` sends (Super+E with no paths)."""
        self.request("open", paths=list(paths))

    def file_manager(self, method: str, uris: list[str]) -> subprocess.CompletedProcess[str]:
        """Call ``org.freedesktop.FileManager1.<method>`` on the private session bus, as other apps do."""
        array = "[" + ", ".join(f"'{u}'" for u in uris) + "]"
        argv = [
            "gdbus", "call", "--session", "--dest", "org.freedesktop.FileManager1",
            "--object-path", "/org/freedesktop/FileManager1",
            "--method", f"org.freedesktop.FileManager1.{method}", array, "",
        ]  # fmt: skip
        return subprocess.run(  # noqa: S603 - gdbus with fixed arguments on the private bus
            argv, env=self.shell.env, capture_output=True, text=True, timeout=GDBUS_TIMEOUT_S, check=False
        )

    def windows(self) -> list[dict[str, object]]:
        """The showing frames (windows) in the accessibility tree."""
        return [n for n in self.shell.tree() if n["role"] == "frame" and n["showing"]]

    def wait(self, ready: Callable[[], object], timeout: float = shell_driver.WAIT_S) -> bool:
        """Whether ``ready()`` became true within ``timeout`` (a ceiling against a hang)."""
        return wait_for(ready, timeout)


def lay_out_home(home: Path, files: dict[str, str] | None = None) -> None:
    """The fixture tree in ``home``."""
    for relative, text in (files if files is not None else FIXTURE).items():
        path = home / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


@contextlib.contextmanager
def running(  # noqa: PLR0913 - the options of a scenario, by keyword
    tmp_path: Path,
    *,
    files: dict[str, str] | None = None,
    open_window: bool = True,
    extra_env: dict[str, str] | None = None,
    gpu: bool = False,
    prepare: Callable[[Path], None] | None = None,
) -> Iterator[Explorer]:
    """Start File Explorer in a headless Sway with the fixture tree in its home (and a window, unless not asked)."""
    home = tmp_path / "home"
    home.mkdir(parents=True, exist_ok=True)
    lay_out_home(home, files)
    if prepare is not None:
        prepare(home)
    command = [str(BINARY), "--open"] if open_window else [str(BINARY)]
    # the system's MIME database (types and their names); the fixture apps stay the only apps listed first
    env = {"XDG_DATA_DIRS": f"{tmp_path / 'data'}{os.pathsep}{SYSTEM_DATA}"} | (extra_env or {})
    with shell_driver.running(
        tmp_path, command=command, ready_line="\0never\0", wait=False, extra_env=env, gpu=gpu
    ) as shell:
        explorer = Explorer(shell)
        if not wait_for(explorer.answers, shell_driver.READY_TIMEOUT_S):
            msg = f"File Explorer did not start: {shell.output()[-3000:]}"
            raise RuntimeError(msg)
        yield explorer


def binary_built() -> bool:
    """Whether File Explorer and the test tools are built."""
    return BINARY.exists() and shell_driver.binary_built()
