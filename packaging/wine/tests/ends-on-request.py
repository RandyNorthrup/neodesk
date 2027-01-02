#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2027 Randy Northrup

"""Check that every process of Wine ends when it is asked to, as systemd does at the end of a session (issue #467).

Usage: ends-on-request.py [WINE]
"""

from __future__ import annotations

import contextlib
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

START_LIMIT = 120.0  # seconds; a new prefix is made first
END_LIMIT = 5.0
STEP = 0.1


def read(path: Path) -> bytes:
    """Return what a file in /proc says, or nothing when the process has ended."""
    try:
        return path.read_bytes()
    except OSError:
        return b""


def processes_of(prefix: Path) -> dict[int, str]:
    """Return the running processes of this prefix with their names."""
    setting = b"WINEPREFIX=" + os.fsencode(prefix)
    found = {}
    for process in Path("/proc").glob("[0-9]*"):
        if setting in read(process / "environ").split(b"\0"):
            name = read(process / "cmdline").split(b"\0")[0].decode(errors="replace")
            found[int(process.name)] = name.replace("\\", "/").rsplit("/", 1)[-1]
    return found


def wait_for_controllers(prefix: Path) -> bool:
    """Wait until the driver for game controllers runs: SDL is what kept its process alive."""
    deadline = time.monotonic() + START_LIMIT
    while time.monotonic() < deadline:
        if any(b"libSDL" in read(Path(f"/proc/{number}/maps")) for number in processes_of(prefix)):
            return True
        time.sleep(STEP)
    return False


def signal_all(prefix: Path, number: signal.Signals) -> None:
    """Send a signal to all processes of the prefix. Each one that ends can take others with it, so some are gone."""
    for process in processes_of(prefix):
        with contextlib.suppress(ProcessLookupError):
            os.kill(process, number)


def ask_to_end(prefix: Path) -> dict[int, str]:
    """Send SIGTERM to all processes at once and return those that are still there after the limit."""
    signal_all(prefix, signal.SIGTERM)
    deadline = time.monotonic() + END_LIMIT
    while (left := processes_of(prefix)) and time.monotonic() < deadline:
        time.sleep(STEP)
    return left


def main() -> int:
    """Run a program that has no window, end everything, and report what stayed."""
    wine = sys.argv[1] if len(sys.argv) > 1 else "wine"
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
        prefix = Path(work) / "prefix"
        environment = os.environ | {"WINEPREFIX": str(prefix), "WINEDEBUG": "-all"}
        environment.pop("SDL_NO_SIGNAL_HANDLERS", None)
        program = subprocess.Popen(  # noqa: S603
            [wine, "ping", "-n", "600", "127.0.0.1"],
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            if not wait_for_controllers(prefix):
                sys.stdout.write("The driver for game controllers did not start with SDL, so nothing was checked.\n")
                return 2
            time.sleep(1)  # SDL installs its handlers right after it is loaded
            left = ask_to_end(prefix)
        finally:
            signal_all(prefix, signal.SIGKILL)
            program.wait()
    for number, name in left.items():
        sys.stdout.write(f"{name} ({number}) is still running {END_LIMIT:.0f} seconds after SIGTERM.\n")
    if not left:
        sys.stdout.write("All processes ended.\n")
    return 1 if left else 0


if __name__ == "__main__":
    sys.exit(main())
