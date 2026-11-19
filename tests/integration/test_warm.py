"""The warm host serves requests on its private socket inside a real (headless) Wayland session."""

import os
import subprocess
import sys
import time
from typing import TYPE_CHECKING

import pytest

from neodesk import ipc
from tests.ui.harness import Session, headless_sway

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

pytestmark = pytest.mark.integration

READY_TIMEOUT_S = 10.0
POLL_S = 0.05


@pytest.fixture
def warm_host(tmp_path: Path) -> Iterator[tuple[Session, Path]]:
    with headless_sway(tmp_path) as session:
        env = session.env | {"HOME": str(tmp_path / "home")}
        log = (tmp_path / "warm.log").open("w")
        proc = subprocess.Popen(
            [sys.executable, "-m", "neodesk", "warm"], env=env, stdout=log, stderr=subprocess.STDOUT
        )
        sock = session.runtime_dir / "neodesk-warm.sock"
        try:
            deadline = time.monotonic() + READY_TIMEOUT_S
            while not sock.exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    pytest.fail(f"warm host did not start: {(tmp_path / 'warm.log').read_text()}")
                time.sleep(POLL_S)
            yield session, sock
        finally:
            proc.terminate()
            proc.wait(timeout=READY_TIMEOUT_S)
            log.close()
        assert not sock.exists(), "the host must remove its socket on exit"


def test_ping_answers_with_the_host_pid(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    result = ipc.call(sock, ipc.Request("ping"))
    assert isinstance(result, dict)
    assert isinstance(result["pid"], int)
    assert result["pid"] != os.getpid()


def test_unknown_commands_and_malformed_requests_are_rejected(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    with pytest.raises(ipc.RemoteError, match="unknown command 'nope'"):
        ipc.call(sock, ipc.Request("nope"))
    import socket  # noqa: PLC0415

    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as raw:
        raw.connect(str(sock))
        raw.sendall(ipc.encode({"v": 99, "cmd": "ping"}))
        reply = ipc.receive(raw)
    assert reply == {"ok": False, "error": "unsupported protocol version 99"}
