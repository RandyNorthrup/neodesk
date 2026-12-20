# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-SEC-2 and the protocol contract: framing, validation, 0600 sockets, stale and live socket handling."""

import json
import socket
import stat
import struct
import threading
from typing import TYPE_CHECKING

import pytest
from hypothesis import given
from hypothesis import strategies as st

from tests.neodesk import ipc

if TYPE_CHECKING:
    from pathlib import Path


def test_encode_produces_length_prefixed_compact_json() -> None:
    frame = ipc.encode({"ok": True})
    assert frame == struct.pack(">I", 11) + b'{"ok":true}'


def test_oversized_messages_are_rejected_both_ways() -> None:
    with pytest.raises(ipc.ProtocolError, match="exceeds"):
        ipc.encode({"x": "y" * ipc.MAX_MESSAGE})
    left, right = socket.socketpair()
    with left, right:
        left.sendall(struct.pack(">I", ipc.MAX_MESSAGE + 1))
        with pytest.raises(ipc.ProtocolError, match="exceeds"):
            ipc.receive(right)


@pytest.mark.parametrize(
    ("payload", "error"),
    [
        ({"v": 2, "cmd": "ping"}, "unsupported protocol version"),
        ({"v": 1}, "no command"),
        ({"v": 1, "cmd": ""}, "no command"),
        ({"v": 1, "cmd": "ping", "args": [1]}, "not an object"),
    ],
)
def test_invalid_requests_are_rejected(payload: dict[str, ipc.JsonValue], error: str) -> None:
    with pytest.raises(ipc.ProtocolError, match=error):
        ipc.parse_request(payload)


def test_valid_request_parses() -> None:
    assert ipc.parse_request({"v": 1, "cmd": "ping", "args": {"a": 1}}) == ipc.Request("ping", {"a": 1})


@given(st.binary(max_size=256))
def test_decoding_arbitrary_bytes_never_crashes_with_anything_but_protocol_error(body: bytes) -> None:
    try:
        decoded = ipc.decode_body(body)
    except ipc.ProtocolError:
        return
    assert isinstance(decoded, dict)
    assert json.loads(body.decode()) == decoded


def test_listening_socket_is_private_and_removed(tmp_path: Path) -> None:
    path = tmp_path / "s.sock"
    with ipc.listening(path):
        assert stat.S_IMODE(path.stat().st_mode) == 0o600  # independent of the constant under test
    assert not path.exists()


def test_stale_socket_is_replaced_but_a_live_one_is_refused(tmp_path: Path) -> None:
    path = tmp_path / "s.sock"
    stale = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    stale.bind(str(path))
    stale.close()  # bound file left behind, nobody listening
    with ipc.listening(path), pytest.raises(FileExistsError), ipc.listening(path):
        pass


def _serve_once(server: socket.socket, reply: bytes, seen: list[dict[str, ipc.JsonValue]]) -> None:
    conn, _ = server.accept()
    with conn:
        seen.append(ipc.receive(conn))
        conn.sendall(reply)


def test_call_round_trip_and_remote_error(tmp_path: Path) -> None:
    path = tmp_path / "s.sock"
    with ipc.listening(path) as server:
        seen: list[dict[str, ipc.JsonValue]] = []
        worker = threading.Thread(target=_serve_once, args=(server, ipc.reply_ok({"n": 1}), seen))
        worker.start()
        assert ipc.call(path, ipc.Request("ping", {"x": 2})) == {"n": 1}
        worker.join()
        assert seen == [{"v": 1, "cmd": "ping", "args": {"x": 2}}]

        worker = threading.Thread(target=_serve_once, args=(server, ipc.reply_error("boom"), seen))
        worker.start()
        with pytest.raises(ipc.RemoteError, match="boom"):
            ipc.call(path, ipc.Request("ping"))
        worker.join()


def test_call_to_missing_socket_raises_oserror(tmp_path: Path) -> None:
    with pytest.raises(OSError):  # noqa: PT011 - "not running" is any OSError by contract
        ipc.call(tmp_path / "absent.sock", ipc.Request("ping"))


def test_error_messages_carry_the_offending_value() -> None:
    with pytest.raises(ipc.ProtocolError, match="unsupported protocol version 7"):
        ipc.parse_request({"v": 7, "cmd": "ping"})
    with pytest.raises(ipc.ProtocolError, match="not UTF-8 JSON: Expecting value"):
        ipc.decode_body(b"nope")
    with pytest.raises(ipc.ProtocolError, match="not UTF-8 JSON: 'utf-8' codec"):
        ipc.decode_body(b"\xff")
    left, right = socket.socketpair()
    with left, right:
        left.sendall(struct.pack(">I", 70000))
        with pytest.raises(ipc.ProtocolError, match="message of 70000 bytes exceeds 65536"):
            ipc.receive(right)


def test_connection_closed_mid_message_is_a_protocol_error() -> None:
    left, right = socket.socketpair()
    with right:
        left.sendall(struct.pack(">I", 10) + b'{"a"')
        left.close()
        with pytest.raises(ipc.ProtocolError, match="closed mid-message"):
            ipc.receive(right)


def test_reply_frames_decode_to_their_contract() -> None:
    assert ipc.decode_body(ipc.reply_ok({"x": 1})[ipc.HEADER.size :]) == {"ok": True, "result": {"x": 1}}
    assert ipc.decode_body(ipc.reply_error("bad")[ipc.HEADER.size :]) == {"ok": False, "error": "bad"}


def test_remote_error_without_a_message_has_a_generic_one(tmp_path: Path) -> None:
    path = tmp_path / "s.sock"
    with ipc.listening(path) as server:
        seen: list[dict[str, ipc.JsonValue]] = []
        worker = threading.Thread(target=_serve_once, args=(server, ipc.encode({"ok": False, "error": 5}), seen))
        worker.start()
        with pytest.raises(ipc.RemoteError, match=r"^request failed$"):
            ipc.call(path, ipc.Request("ping"))
        worker.join()
