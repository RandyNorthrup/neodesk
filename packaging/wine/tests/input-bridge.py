#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Check where the keys go that a Windows program presses with SendInput.

Keys for the program's own window stay in Wine, all others go to the compositor. This script plays the compositor and
says which window is active, so it needs no NeoDesk, only Wine and a display.

Usage: input-bridge.py [WINE]
"""

from __future__ import annotations

import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import NamedTuple

OWN, OTHER, SILENT, REFUSES = "own", "other", "silent", "refuses"
UP, EXTENDED, UNICODE, SCANCODE = 2, 1, 4, 8
K, CTRL, RIGHT_CTRL, VOLUME_UP = 0x4B, 0x11, 0xA3, 0xAF
K_SCAN, EMOJI = 0x25, (0xD83D, 0xDE00)


class Step(NamedTuple):
    """One key event, and where it has to arrive."""

    active: str  # which window is active, or what is wrong with the compositor
    vk: int
    scan: int
    flags: int
    compositor: list[str]  # what the compositor gets
    wine: str  # what held-keys.c prints


CASES = {
    "pressed for another window, released when the own one is active": [
        Step(OTHER, K, 0, 0, ["37 down"], "up 0"),
        Step(OWN, K, 0, UP, ["37 up"], "up 0"),
    ],
    "pressed for the own window, released when another one is active": [
        Step(OWN, K, 0, 0, [], "down 1"),
        Step(OTHER, K, 0, UP, [], "up 1"),
    ],
    "pressed for both, one after the other": [
        Step(OTHER, K, 0, 0, ["37 down"], "up 0"),
        Step(OWN, K, 0, 0, [], "down 1"),
        Step(OWN, K, 0, UP, ["37 up"], "up 1"),
    ],
    "released without a press": [
        Step(OTHER, K, 0, UP, ["37 up"], "up 0"),
        Step(OWN, K, 0, UP, [], "up 1"),
    ],
    "pressed by its key code, released by its scan code": [
        Step(OTHER, K, 0, 0, ["37 down"], "up 0"),
        Step(OWN, 0, K_SCAN, SCANCODE | UP, ["37 up"], "up 0"),
    ],
    "right Ctrl under both of its names": [
        Step(OTHER, RIGHT_CTRL, 0, 0, ["97 down"], "up 0"),
        Step(OWN, CTRL, 0, EXTENDED | UP, ["97 up"], "up 0"),
    ],
    "a letter that is on no key, for another window": [
        Step(OTHER, 0, 0xE4, UNICODE, ["types \u00e4"], "up 0"),
        Step(OWN, 0, 0xE4, UNICODE | UP, [], "up 0"),
    ],
    "a letter that is on no key, for the own window": [
        Step(OWN, 0, 0xE4, UNICODE, [], "down 1"),
        Step(OTHER, 0, 0xE4, UNICODE | UP, [], "up 1"),
    ],
    "an emoji for another window": [
        Step(OTHER, 0, EMOJI[0], UNICODE, [], "up 0"),
        Step(OTHER, 0, EMOJI[1], UNICODE, ["types \U0001f600"], "up 0"),
        Step(OTHER, 0, EMOJI[0], UNICODE | UP, [], "up 0"),
        Step(OTHER, 0, EMOJI[1], UNICODE | UP, [], "up 0"),
    ],
    "a volume key goes to the system": [
        Step(OWN, VOLUME_UP, 0, 0, ["115 down"], "up 0"),
        Step(OWN, VOLUME_UP, 0, UP, ["115 up"], "up 0"),
    ],
    "the compositor does not answer": [
        Step(SILENT, K, 0, 0, [], "down 1"),
        Step(SILENT, K, 0, UP, [], "up 1"),
    ],
    "the compositor refuses the press": [
        Step(REFUSES, K, 0, 0, [], "down 1"),
        Step(OTHER, K, 0, UP, [], "up 1"),
    ],
}


class Compositor:
    """Answers as neodesk-comp does, and remembers what it was asked to press."""

    def __init__(self, address: Path) -> None:
        """Listen at `address`."""
        self.active = OWN
        self.got: list[str] = []
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.bind(str(address))
        self.socket.listen()
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self) -> None:
        """Answer one request after the other."""
        while True:
            client, _ = self.socket.accept()
            with client, client.makefile("rw", encoding="utf-8") as stream:
                request = json.loads(stream.readline())
                if self.active == SILENT:
                    continue
                credentials = client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
                pid = struct.unpack("3i", credentials)[0]
                stream.write(json.dumps(self.answer(request, pid)) + "\n")

    def answer(self, request: dict[str, object], pid: int) -> dict[str, object]:
        """Return the answer to `request` of the process `pid`."""
        if request["cmd"] == "active_window":
            return {"pid": pid if self.active == OWN else 1}
        if self.active == REFUSES:
            return {"error": "refused"}
        if request["cmd"] == "inject_unicode":
            self.got.append(f"types {chr(int(str(request['codepoint'])))}")
        else:
            self.got.append(f"{request['keycode']} {'down' if request['pressed'] else 'up'}")
        return {"status": "ok"}


def main() -> int:
    """Run all cases and return the exit code."""
    wine = sys.argv[1] if len(sys.argv) > 1 else shutil.which("wine") or sys.exit("input-bridge.py needs Wine")
    compiler = shutil.which("x86_64-w64-mingw32-gcc") or sys.exit("input-bridge.py needs x86_64-w64-mingw32-gcc")
    wrong = 0
    with tempfile.TemporaryDirectory(prefix="input-bridge.") as name:
        folder = Path(name)
        program = folder / "held-keys.exe"
        source = Path(__file__).with_name("held-keys.c")
        subprocess.run([compiler, "-Wall", "-Werror", "-o", program, source], check=True)  # noqa: S603
        compositor = Compositor(folder / "comp.sock")
        env = {**os.environ, "NEODESK_COMP_SOCKET": str(folder / "comp.sock"), "WINEDEBUG": "-all"}
        env.pop("NEODESK_SENDINPUT_BRIDGE", None)
        command = [wine, str(program)]
        with subprocess.Popen(  # noqa: S603
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env
        ) as keys:
            if keys.stdin is None or keys.stdout is None:
                return 1
            for case, steps in CASES.items():
                for number, step in enumerate(steps, 1):
                    compositor.active, compositor.got = step.active, []
                    keys.stdin.write(f"{step.vk:x} {step.scan:x} {step.flags:x}\n")
                    keys.stdin.flush()
                    printed = keys.stdout.readline().strip()
                    if (compositor.got, printed) != (step.compositor, step.wine):
                        wrong += 1
                        sys.stdout.write(
                            f"WRONG {case}, step {number}:\n"
                            f"  compositor got {compositor.got}, expected {step.compositor}\n"
                            f"  Wine: {printed!r}, expected {step.wine!r}\n"
                        )
            keys.stdin.close()
    sys.stdout.write(f"{wrong} wrong in {len(CASES)} cases\n")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main())
