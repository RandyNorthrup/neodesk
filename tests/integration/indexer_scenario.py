"""The file index as a service, run as either implementation: the Python reference or the native binary.

``serve_command`` names how each one is started (the native one through the native ``neodesk`` command, which
starts ``neodesk-indexer`` in its place, as the unit does); ``Service`` runs one and waits for its first scan.
"""

import functools
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import IO, TYPE_CHECKING, Self

import pytest

from neodesk import ipc, paths
from neodesk.indexer import store
from tests import cargo_target

if TYPE_CHECKING:
    from collections.abc import Callable

ROOT = Path(__file__).parents[2]
BUILD_ENV = dict(os.environ)  # read at import, before tests point HOME at a temporary folder (rustup reads it)
CARGO = shutil.which("cargo")
IMPLEMENTATIONS = ("python", "native")
START_TIMEOUT_S = 10.0
STOP_TIMEOUT_S = 10.0
POLL_S = 0.01
BUILD_TIMEOUT_S = 600
CLI_TIMEOUT_S = 30
FIRST_SCAN = "neodesk-indexer: indexed "  # both log each scan: "indexed N entries, watching N folders in S s"
NATIVE_PROGRAM = "neodesk-indexer"  # the native command runs it in its own place: same process, this name


@functools.cache
def native_dir() -> Path:
    """The folder holding the freshly built native binaries (``neodesk``, ``neodesk-indexer`` and ``neodesk-bar``)."""
    if CARGO is None:
        pytest.skip("the Rust toolchain builds the native binaries")
    subprocess.run(  # noqa: S603 - cargo building this repository
        [CARGO, "build", "--quiet", "-p", "neodesk", "-p", "neodesk-indexer", "-p", "neodesk-bar"],
        cwd=ROOT,
        env=BUILD_ENV,
        check=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return cargo_target.debug()


def neodesk_command(implementation: str) -> list[str]:
    """The ``neodesk`` command of one implementation."""
    if implementation == "native":
        return [str(native_dir() / "neodesk")]
    return [sys.executable, "-m", "neodesk"]


def serve_command(implementation: str) -> list[str]:
    """``neodesk indexer serve``, as the unit runs it, for one implementation."""
    return [*neodesk_command(implementation), "indexer", "serve"]


def environment() -> dict[str, str]:
    """This process's environment (the test's XDG folders), with the Python package under test importable."""
    search_path = [str(ROOT / "src"), *filter(None, os.environ.get("PYTHONPATH", "").split(os.pathsep))]
    return os.environ | {"PYTHONPATH": os.pathsep.join(search_path)}


def cli(implementation: str, *args: str, cache_home: Path | None = None) -> subprocess.CompletedProcess[str]:
    """One implementation's ``neodesk`` command, run to completion in the test's XDG environment."""
    extra = {"XDG_CACHE_HOME": str(cache_home)} if cache_home is not None else {}
    return subprocess.run(  # noqa: S603 - our own command
        [*neodesk_command(implementation), *args],
        env=environment() | extra,
        capture_output=True,
        text=True,
        timeout=CLI_TIMEOUT_S,
        check=False,
    )


def names(db: Path, query: str) -> set[str]:
    """The names a search finds, read by the Python launcher's own query."""
    return {hit.name for hit in store.search(db, query)}


def ready(db: Path) -> bool:
    """Whether the index answers searches (its first scan is done)."""
    try:
        store.search(db, "x")
    except store.IndexUnavailableError:
        return False
    return True


class Service:
    """One implementation's indexer service, running in the test's XDG environment."""

    def __init__(self, implementation: str, dirs: paths.XdgDirs, log: Path, cache_home: Path | None = None) -> None:
        """Prepare to run ``implementation`` against ``dirs`` (its index in ``cache_home``), logging to ``log``."""
        self.implementation = implementation
        self.dirs = dirs
        self.log_path = log
        self.log: IO[str] | None = None
        self.proc: subprocess.Popen[str] | None = None
        self.returncode: int | None = None
        self.cache_home = cache_home or dirs.cache_home

    def __enter__(self) -> Self:
        """Start the service and wait for its first full scan."""
        self.log = self.log_path.open("w")
        self.proc = subprocess.Popen(  # noqa: S603 - our own command
            serve_command(self.implementation),
            env=environment() | {"XDG_CACHE_HOME": str(self.cache_home)},
            stdout=self.log,
            stderr=self.log,
            text=True,
        )
        # Its own first scan, which it logs: an index left by an earlier run may read ready before this one starts.
        self.wait_for(lambda: FIRST_SCAN in self.text() and ready(self.db), START_TIMEOUT_S)
        program = Path(f"/proc/{self.proc.pid}/comm").read_text(encoding="utf-8").strip()
        expected = NATIVE_PROGRAM if self.implementation == "native" else Path(sys.executable).name
        assert program == expected, f"the {self.implementation} indexer runs as {program}"
        return self

    def __exit__(self, *_exc: object) -> None:
        """Stop the service as systemd does (SIGTERM) and record how it ended."""
        assert self.proc is not None
        assert self.log is not None
        self.proc.terminate()
        self.returncode = self.proc.wait(timeout=STOP_TIMEOUT_S)
        self.log.close()

    @property
    def db(self) -> Path:
        """The index this service writes."""
        return self.cache_home / paths.APP_NAME / store.DB_NAME

    @property
    def pid(self) -> int:
        """The service's process."""
        assert self.proc is not None
        return self.proc.pid

    def text(self) -> str:
        """What the service has logged."""
        return self.log_path.read_text(encoding="utf-8")

    def call(self, cmd: str) -> ipc.JsonValue:
        """One request on the service's socket."""
        return ipc.call(self.dirs.socket("indexer"), ipc.Request(cmd))

    def wait_for(self, condition: Callable[[], bool], budget_s: float) -> float:
        """Wait until ``condition()`` holds; returns the seconds it took (fails after ``budget_s``)."""
        started = time.monotonic()
        while not condition():
            assert self.proc is not None
            if self.proc.poll() is not None:
                pytest.fail(f"the {self.implementation} indexer stopped: {self.text()}")
            if time.monotonic() - started > budget_s:
                pytest.fail(f"the index did not reflect the change within the budget ({self.implementation})")
            time.sleep(POLL_S)
        return time.monotonic() - started
