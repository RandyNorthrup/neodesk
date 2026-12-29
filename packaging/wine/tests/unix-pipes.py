#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Compare what Wine and Windows 11 answer about pipes, sockets, files and the null device (issue #187).

Usage: unix-pipes.py [WINE]              on Linux: builds unix-pipes.c and runs it with Wine
       unix-pipes.py --windows TEST.EXE  on Windows: runs the same program there
"""

from __future__ import annotations

import os
import shutil
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

# Read from Windows 11 with this script. A pipe that is not there answers with error 1 or 87.
PIPE = "type=3 set=0 info=0 mode=0 configuration=2"
FILE = "type=1 set=87 info=87 mode=87"
NULL = "type=2 set=1 info=87 mode=87"
EXPECTED = {
    "null device": [NULL, NULL],
    "file": [FILE, FILE],
    "empty pipe": [
        f"{PIPE} instances=1/1 unread=0 waiting=0 state=3 end=1",
        f"{PIPE} instances=1/1 unread=0 waiting=0 state=3 end=0",
    ],
    "pipe with data": [
        f"{PIPE} instances=1/1 unread=100 waiting=0 state=3 end=1",
        f"{PIPE} instances=1/1 unread=0 waiting=60 state=3 end=0",
    ],
    "closed pipe": [
        f"{PIPE} instances=1/1 unread=100 waiting=0 state=4 end=1",
        f"{PIPE} instances=0/1 unread=0 waiting=0 state=4 end=0",
    ],
    # Windows has no socket as a standard stream; it has to behave like a pipe that goes both ways.
    "socket": [
        f"{PIPE} instances=1/1 unread=100 waiting=0 state=3 end=0",
        f"{PIPE} instances=1/1 unread=0 waiting=0 state=3 end=0",
    ],
}


def ask(command: list[str], stdin: int, stderr: int) -> list[str]:
    """Run the program with these streams and return its answers without the name of the stream."""
    run = subprocess.run(  # noqa: S603
        command,
        stdin=stdin,
        stdout=subprocess.PIPE,
        stderr=stderr,
        check=True,
        timeout=120,
    )
    return [line.split(" ", 1)[1] for line in run.stdout.decode().splitlines()]


def ask_about_pipes(command: list[str], unread: int = 0, waiting: int = 0, *, closed: bool = False) -> list[str]:
    """Run the program with two pipes that have this many bytes in them."""
    (stdin, fill), (drain, stderr) = os.pipe(), os.pipe()
    os.write(fill, bytes(unread))
    os.write(stderr, bytes(waiting))
    if closed:
        os.close(fill)
        os.close(drain)
    try:
        return ask(command, stdin, stderr)
    finally:
        for number in (stdin, stderr) if closed else (stdin, fill, drain, stderr):
            os.close(number)


def ask_all(command: list[str], work: Path) -> dict[str, list[str]]:
    """Return the answers for every kind of stream."""
    answers = {"null device": ask(command, subprocess.DEVNULL, subprocess.DEVNULL)}
    with (work / "stream").open("wb+") as file:
        answers["file"] = ask(command, file.fileno(), file.fileno())
    answers["empty pipe"] = ask_about_pipes(command)
    answers["pipe with data"] = ask_about_pipes(command, 100, 60)
    answers["closed pipe"] = ask_about_pipes(command, 100, closed=True)
    if sys.platform != "win32":
        pairs = [socket.socketpair(), socket.socketpair()]
        pairs[0][0].sendall(bytes(100))
        answers["socket"] = ask(command, pairs[0][1].fileno(), pairs[1][1].fileno())
        for end in (*pairs[0], *pairs[1]):
            end.close()
    return answers


def with_wine(wine: str, work: Path) -> dict[str, list[str]]:
    """Build the test program and ask it with Wine, in a new prefix."""
    program = work / "test.exe"
    source = Path(__file__).with_suffix(".c")
    compiler = shutil.which("x86_64-w64-mingw32-gcc")
    if compiler is None:
        sys.exit("unix-pipes.py needs x86_64-w64-mingw32-gcc")
    build = [compiler, "-Wall", "-Wextra", "-Werror", str(source), "-lntdll", "-o", str(program)]
    subprocess.run(build, check=True)  # noqa: S603
    os.environ |= {"WINEPREFIX": str(work / "prefix"), "WINEDEBUG": "-all"}
    try:
        # The first start fills the prefix; its helpers must not hold the streams of the test.
        subprocess.run(  # noqa: S603
            [wine, "wineboot", "--init"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=True,
        )
        return ask_all([wine, str(program)], work)
    finally:
        subprocess.run([Path(wine).with_name("wineserver"), "-k"], check=False)  # noqa: S603


def main() -> int:
    """Print every answer and return 1 when one differs from Windows."""
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache, prefix="unix-pipes.") as name:
        work = Path(name)
        if sys.argv[1:2] == ["--windows"]:
            answers = ask_all([sys.argv[2]], work)
        else:
            answers = with_wine(sys.argv[1] if len(sys.argv) > 1 else "/usr/bin/wine", work)
    wrong = 0
    for kind, lines in answers.items():
        for stream, got, expected in zip(("input", "error"), lines, EXPECTED[kind], strict=True):
            wrong += got != expected
            sys.stdout.write(f"{'ok   ' if got == expected else 'WRONG'} {kind}, {stream}: {got}\n")
            if got != expected:
                sys.stdout.write(f"      Windows 11 says: {expected}\n")
    return int(wrong > 0)


if __name__ == "__main__":
    sys.exit(main())
