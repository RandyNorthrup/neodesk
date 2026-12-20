# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A stand-in for Hyprland's request socket, for driving the native desktop process from outside.

The process finds Hyprland by ``$HYPRLAND_INSTANCE_SIGNATURE`` under its runtime folder and talks to
``.socket.sock`` as ``hyprctl`` does (``j/clients``, ``dispatch …``). This one answers from a function and records every
request; it serves on a thread of the test process.
"""

import socket
import threading
from collections.abc import Callable
from pathlib import Path

SIGNATURE = "neodesk-test"  # the stand-in instance
REQUEST_MAX = 4096


def ok_and_empty(request: str) -> bytes:
    """Hyprland's answer to a command ("ok") and to a JSON request with nothing in it."""
    return b"[]" if request.startswith("j/") else b"ok"


class FakeHyprland:
    """Hyprland's request socket in ``runtime`` (the session's runtime folder), answering with ``answer``."""

    def __init__(self, runtime: Path, answer: Callable[[str], bytes] = ok_and_empty) -> None:
        folder = runtime / "hypr" / SIGNATURE
        folder.mkdir(parents=True, exist_ok=True)
        self.answer = answer
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(folder / ".socket.sock"))
        self.server.listen()
        self.requests: list[str] = []
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self) -> None:
        while True:
            try:
                conn, _ = self.server.accept()
            except OSError:
                return
            with conn:
                request = conn.recv(REQUEST_MAX).decode()
                self.requests.append(request)
                conn.sendall(self.answer(request))

    def commands(self) -> list[str]:
        """The requests that were not questions (JSON requests are)."""
        return [r for r in self.requests if not r.startswith("j/")]

    def close(self) -> None:
        self.server.close()
