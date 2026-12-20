# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Drive File Explorer (``neodesk-explorer``) from outside, as a user and the desktop do.

A scenario starts the binary in the headless compositor with a private home holding a fixture tree, a private
session bus and accessibility bus (``tests/ui/shell_driver.py``'s session), then uses only what is outside the
process: its socket's requests, ``org.freedesktop.FileManager1`` on the private bus, simulated keys and pointer, its
accessibility tree, the screen and the files.
"""

import contextlib
import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from tests import cargo_target, sandbox
from tests.neodesk import ipc
from tests.ui import shell_driver
from tests.ui.harness import SWAY_CONFIG, Session
from tests.ui.shell_driver import Shell, wait_for

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

BINARY = Path(os.environ.get("NEODESK_EXPLORER", cargo_target.debug() / "neodesk-explorer"))
SOCKET = "neodesk-explorer.sock"
SYSTEM_DATA = "/usr/share"
EDIT_PATH = "Edit path"  # the address bar's accessible name
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
ROW_ROLES = {"list item", "table row", "row", "table cell", "tree item"}
GVFSD = Path("/usr/lib/gvfsd")
GVFSD_METADATA = Path("/usr/lib/gvfsd-metadata")
GVFS_START_S = 20.0
ATSPI_CLI = Path(__file__).with_name("atspi_cli.py")
# File Explorer adds letters typed within a second into one name to jump to (VIEW-16); a scenario that selects two
# items by typing waits this long between them, as a user pauses.
TYPE_AHEAD_S = 1.1
REQUEST_TIMEOUT_S = 10.0
GDBUS_TIMEOUT_S = 10.0
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")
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
    daemons: list[subprocess.Popen[bytes]] = field(default_factory=list)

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

    def titles(self) -> list[str]:
        """The titles of the showing windows."""
        return [str(n["name"]) for n in self.windows()]

    def showing(self, name: str, role: str | None = None) -> list[dict[str, object]]:
        """The showing nodes called ``name`` (of ``role``)."""
        return self.shell.showing(name, role)

    def has(self, name: str, role: str | None = None) -> bool:
        """Whether a node called ``name`` (of ``role``) is showing."""
        return bool(self.showing(name, role))

    def starting(self, prefix: str, role: str | None = None) -> list[dict[str, object]]:
        """The showing nodes whose name starts with ``prefix`` (a row's name begins with the item's name)."""
        return [
            n
            for n in self.shell.tree()
            if str(n["name"]).startswith(prefix) and n["showing"] and (role is None or n["role"] == role)
        ]

    def selected_rows(self) -> list[str]:
        """The names of the selected rows and tiles."""
        return [
            str(n["name"]) for n in self.shell.tree() if n["showing"] and n.get("selected") and n["role"] in ROW_ROLES
        ]

    def editing(self, text: str) -> bool:
        """Whether an entry holding ``text`` is showing (renaming in place, an address being typed)."""
        return any(n["showing"] and n["role"] in {"text", "entry"} and n.get("text") == text for n in self.shell.tree())

    def key(self, name: str, modifier: str = "") -> None:
        """Press a key (``modifier``: ctrl, shift, alt, ctrl-shift, ctrl-alt)."""
        self.shell.key(name, modifier=modifier)

    def type(self, text: str) -> None:
        """Type ``text``."""
        self.shell.type(text)

    def act(self, name: str, role: str | None = None) -> bool:
        """Activate the showing node called ``name`` (a click through its accessible action)."""
        return self.shell.act(name, role)

    def go(self, path: Path | str) -> None:
        """Ctrl+L, type ``path``, Enter: as a user goes somewhere by its address."""
        self.key("l", "ctrl")
        # the keys go on once the address bar has them
        if not self.wait(self.address_bar_has_keys):
            msg = "Ctrl+L did not give the address bar the keyboard"
            raise AssertionError(msg)
        self.type(str(path))
        self.key("Return")

    def address_bar_has_keys(self) -> bool:
        """Whether the address bar is being edited, with the keyboard."""
        return any(n["focused"] and n["name"] == EDIT_PATH for n in self.shell.tree())

    def tree_of(self, pid: int) -> list[dict[str, object]]:
        """Another program's accessibility tree in this session (a GTK app's file dialog)."""
        proc = subprocess.run(  # noqa: S603 - our interpreter and the repository's own script
            [sys.executable, str(ATSPI_CLI), str(pid), "dump"],
            env={k: v for k, v in self.shell.env.items() if k != "LD_PRELOAD"},
            capture_output=True,
            text=True,
            timeout=REQUEST_TIMEOUT_S * 3,
            check=False,
        )
        return [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]

    def stats(self) -> dict[str, object]:
        """File Explorer's built-in timings."""
        answer = self.request("stats")
        assert isinstance(answer, dict)
        return {str(key): value for key, value in answer.items()}

    def boxes(self) -> list[dict[str, Any]]:
        """Every shown widget: its classes, box, text, font and colour (``crates/neodesk-explorer/src/boxes.rs``)."""
        found: list[dict[str, Any]] = []
        while True:
            page = self.request("boxes", skip=len(found))
            assert isinstance(page, list)
            if not page:
                return found
            found.extend(box for box in page if isinstance(box, dict))


@pytest.fixture(scope="session")
def explorer_built() -> None:
    """``cargo build`` of File Explorer, the command, the index and the test keyboard (up to date: seconds)."""
    subprocess.run(
        [  # noqa: S607 - cargo, from PATH as the developer runs it
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk",
            "-p",
            "neodesk-explorer",
            "-p",
            "neodesk-indexer",
            "-p",
            "neodesk-shell",
            "-p",
            "neodesk-view",
            "--bin",
            "neodesk",
            "--bin",
            "neodesk-explorer",
            "--bin",
            "neodesk-indexer",
            "--bin",
            "neodesk-shell",
            "--bin",
            "neodesk-view",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


FIRST_RUN_DONE = Path("neodesk/explorer/first-run-done")  # in XDG_DATA_HOME (the test's "data")


def lay_out_home(home: Path, files: dict[str, str] | None = None) -> None:
    """The fixture tree in ``home``."""
    for relative, text in (files if files is not None else FIXTURE).items():
        path = home / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")


def _start_gvfs(env: dict[str, str]) -> list[subprocess.Popen[bytes]]:
    """A private ``gvfsd`` and ``gvfsd-metadata`` on the session's own bus (the Recycle Bin, ``trash:///``)."""
    started = [
        subprocess.Popen([str(program), "--replace"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # noqa: S603 - GVfs
        for program in (GVFSD, GVFSD_METADATA)
    ]
    subprocess.run(  # noqa: S603 - gdbus with fixed arguments
        ["gdbus", "wait", "--session", "--timeout", str(int(GVFS_START_S)), "org.gtk.vfs.Daemon"],  # noqa: S607
        env=env,
        check=True,
        timeout=GVFS_START_S * 2,
    )
    return started


def stop_gvfs(started: list[subprocess.Popen[bytes]]) -> None:
    """Stop the private GVfs, its back ends (``gvfsd-trash`` outlives ``gvfsd`` otherwise) included."""
    while started:
        root = started.pop()
        sandbox.kill([*sandbox.descendants(root.pid).values()])
        root.kill()
        root.wait(timeout=GVFS_START_S)


@contextlib.contextmanager
def running(  # noqa: PLR0913 - the options of a scenario, by keyword
    tmp_path: Path,
    *,
    files: dict[str, str] | None = None,
    open_window: bool = True,
    extra_env: dict[str, str] | None = None,
    gpu: bool = False,
    prepare: Callable[[Path], None] | None = None,
    gvfs: bool = False,
    command: list[str] | None = None,
    sway_config: str = SWAY_CONFIG,
    apps: dict[str, str] | None = None,
    services: Callable[[dict[str, str]], list[subprocess.Popen[bytes]]] | None = None,
    run_launched: bool = False,
    first_run: bool = False,
) -> Iterator[Explorer]:
    """Start File Explorer in a headless Sway with the fixture tree in its home (and a window, unless not asked).

    With ``gvfs``, a private GVfs runs on the session's bus first, as in the real session, for the Recycle Bin;
    ``services`` starts other stand-ins there first (given the session's environment), stopped as GVfs is.
    ``command`` runs File Explorer another way (inside a private mount namespace).
    """
    home = tmp_path / "home"
    home.mkdir(parents=True, exist_ok=True)
    lay_out_home(home, files)
    if not first_run:  # File Explorer's first run pins the default folders (FIRST-01): a scenario pins what it needs
        done = tmp_path / "data" / FIRST_RUN_DONE
        done.parent.mkdir(parents=True, exist_ok=True)
        done.touch()
    if prepare is not None:
        prepare(home)
    command = command or ([str(BINARY), "--open"] if open_window else [str(BINARY)])
    # the system's MIME database (types and their names); the fixture apps stay the only apps listed first
    env = {"XDG_DATA_DIRS": f"{tmp_path / 'data'}{os.pathsep}{SYSTEM_DATA}"} | (extra_env or {})
    daemons: list[subprocess.Popen[bytes]] = []

    def with_gvfs(session: Session) -> None:
        if gvfs:
            gvfs_env = session.env | {"HOME": str(home), "XDG_DATA_HOME": str(tmp_path / "data")} | env
            daemons.extend(_start_gvfs(gvfs_env))
        if services is not None:  # stand-ins on the session's bus, before File Explorer starts
            daemons.extend(services(session.env | {"HOME": str(home)} | env))

    try:
        with shell_driver.running(
            tmp_path,
            command=command,
            ready_line="\0never\0",
            wait=False,
            extra_env=env,
            gpu=gpu,
            prepare=with_gvfs,
            sway_config=sway_config,
            apps=apps,
            run_launched=run_launched,
        ) as shell:
            explorer = Explorer(shell, daemons)
            if not wait_for(explorer.answers, shell_driver.READY_TIMEOUT_S):
                msg = f"File Explorer did not start: {shell.output()[-3000:]}"
                raise RuntimeError(msg)
            # keys go to the window once it is there (and has the keyboard, as a new window does)
            if open_window and not wait_for(explorer.titles, shell_driver.READY_TIMEOUT_S):
                msg = f"File Explorer showed no window: {shell.output()[-3000:]}"
                raise RuntimeError(msg)
            try:
                yield explorer
            finally:
                stop_gvfs(daemons)
            complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
            assert not complaints, "GTK complained (a defect of the layout, style or code):\n" + "\n".join(complaints)
    finally:
        stop_gvfs(daemons)


def binary_built() -> bool:
    """Whether File Explorer and the test tools are built."""
    return BINARY.exists() and shell_driver.binary_built()
