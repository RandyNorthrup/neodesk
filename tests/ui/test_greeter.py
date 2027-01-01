# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end headless Sway UI test for NeoDesk Greeter (``neodesk-greeter``) against a mock ``greetd`` socket."""

from __future__ import annotations

import json
import re
import socket
import struct
import subprocess
import threading
from pathlib import Path
from typing import Any

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

GREETER_BIN = cargo_target.debug() / "neodesk-greeter"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")


@pytest.fixture(scope="session")
def greeter_built() -> None:
    """Build ``neodesk-greeter`` and ``test_input`` once for the UI session."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-greeter",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-greeter",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("greeter_built")]
__all__ = ["greeter_built"]


def _recv_frame(conn: socket.socket) -> dict[str, Any]:
    raw_len = conn.recv(4)
    assert len(raw_len) == 4
    size = struct.unpack("=I", raw_len)[0]
    buf = bytearray()
    while len(buf) < size:
        chunk = conn.recv(size - len(buf))
        assert chunk
        buf.extend(chunk)
    parsed = json.loads(buf.decode("utf-8"))
    assert isinstance(parsed, dict)
    return parsed


def _send_frame(conn: socket.socket, payload: dict[str, Any]) -> None:
    raw = json.dumps(payload).encode("utf-8")
    conn.sendall(struct.pack("=I", len(raw)) + raw)


def test_greeter_authenticates_and_starts_session_over_greetd_ipc(tmp_path: Path) -> None:
    """Greeter says why it refuses a password, then launches the session cleanly on the right password."""
    sock_path = tmp_path / "greetd.sock"
    cfg_path = tmp_path / "greeter.toml"
    cfg_path.write_text('theme = "rose-gold"\nhide_users = true\n', encoding="utf-8")

    started_cmds: list[list[str]] = []
    locked: list[str] = []
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(str(sock_path))
    srv.listen(4)
    stop_flag = threading.Event()

    def serve() -> None:
        srv.settimeout(0.2)
        while not stop_flag.is_set():
            try:
                conn, _ = srv.accept()
            except TimeoutError:
                continue
            with conn:
                req = _recv_frame(conn)
                if req.get("type") != "create_session":
                    continue
                for said in locked:  # pam_faillock speaks before the password is asked for
                    _send_frame(conn, {"type": "auth_message", "auth_message_type": "info", "auth_message": said})
                    assert "response" not in _recv_frame(conn)
                _send_frame(conn, {"type": "auth_message", "auth_message_type": "secret", "auth_message": "Password:"})
                ans = _recv_frame(conn)
                if locked or ans.get("response") != "secret-pass":
                    code = "pam_authenticate: AUTH_ERR" if locked else "pam_authenticate: PERM_DENIED"
                    _send_frame(conn, {"type": "error", "error_type": "auth_error", "description": code})
                    _recv_frame(conn)  # cancel_session
                    _send_frame(conn, {"type": "success"})
                    continue
                _send_frame(conn, {"type": "success"})
                start_req = _recv_frame(conn)
                cmd = start_req.get("cmd")
                if isinstance(cmd, list):
                    started_cmds.append([str(c) for c in cmd])
                _send_frame(conn, {"type": "success"})

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        with shell_driver.running(
            tmp_path,
            command=[str(GREETER_BIN)],
            ready_line="\0never\0",
            wait=False,
            extra_env={
                "GREETD_SOCK": str(sock_path),
                "NEODESK_GREETER_CONFIG": str(cfg_path),
                "XDG_DATA_DIRS": "/usr/share",
            },
        ) as shell:
            assert wait_for(lambda: bool(shell.showing("Sleep", "button"))), (
                f"greeter never opened: {shell.output()[-1500:]}"
            )
            assert shell.showing("Restart", "button")
            assert shell.showing("Shut down", "button")
            assert shell.showing("Toggle Login Screen Keyboard", "button")

            def says(text: str) -> bool:
                return wait_for(lambda: any(n["name"] == text and n["showing"] for n in shell.tree()))

            # Username entry is focused when hide_users=true -> type username, Tab, wrong password -> why not.
            shell.type("alice")
            shell.key("Tab")
            shell.type("wrong")
            shell.key("Return")
            assert says("Wrong password. Try again."), (
                f"expected wrong-password message: {[n['name'] for n in shell.tree() if n['showing']]}"
            )

            # After three of them the account is locked: the right password is refused, and not called wrong.
            locked.extend(["The account is locked due to 3 failed logins.", "(10 minutes left to unlock)"])
            shell.type("secret-pass")
            shell.key("Return")
            assert says("Too many failed attempts. Try again in 10 minutes.")
            locked.clear()

            # Now type the right password -> StartSession sent and greeter closes cleanly.
            shell.type("secret-pass")
            shell.key("Return")
            assert wait_for(lambda: len(started_cmds) == 1), f"StartSession not received: {shell.output()[-1000:]}"
            assert not COMPLAINT.search(shell.output()), f"GTK/GLib warnings: {shell.output()}"
    finally:
        stop_flag.set()
        thread.join(timeout=2)
        srv.close()
