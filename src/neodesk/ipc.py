"""The request/reply protocol between NeoDesk commands and its resident processes.

A message is a 4-byte big-endian length followed by that many bytes of UTF-8 JSON. Requests are
``{"v": 1, "cmd": <name>, "args": {...}}``; replies are ``{"ok": true, "result": ...}`` or
``{"ok": false, "error": <message>}``. Messages over ``MAX_MESSAGE`` bytes, non-objects and unknown versions are
rejected. Listening sockets are created with mode 0600 so only the user's own processes can connect.
"""

import contextlib
import json
import os
import socket
import struct
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterator

PROTOCOL_VERSION = 1
WARM_SOCKET = "warm"  # the resident host's socket (neodesk.warm serves it; every key's command talks to it)
MAX_MESSAGE = 64 * 1024
HEADER = struct.Struct(">I")
DEFAULT_TIMEOUT_S = 2.0
PROC = Path("/proc")
_STAT_FIELD = 21  # starttime in /proc/<pid>/stat, counted after the command name (fields 3 on)
SOCKET_MODE = 0o600
LISTEN_BACKLOG = 16
CLIENT_TIMEOUT_S = 1.0

type JsonValue = bool | int | float | str | list[JsonValue] | dict[str, JsonValue] | None
type Handler = Callable[[dict[str, JsonValue]], JsonValue]


class ProtocolError(ValueError):
    """A message that does not follow the protocol."""


class RemoteError(RuntimeError):
    """The other side handled the request and reported a failure."""


@dataclass(frozen=True)
class Request:
    """One command for a resident process."""

    cmd: str
    args: dict[str, JsonValue] = field(default_factory=dict)


def encode(payload: dict[str, JsonValue]) -> bytes:
    """Frame ``payload`` for the wire."""
    body = json.dumps(payload, separators=(",", ":")).encode()
    if len(body) > MAX_MESSAGE:
        msg = f"message of {len(body)} bytes exceeds {MAX_MESSAGE}"
        raise ProtocolError(msg)
    return HEADER.pack(len(body)) + body


def decode_body(body: bytes) -> dict[str, JsonValue]:
    """Parse one message body (without its header)."""
    try:
        value = json.loads(body.decode())
    except (UnicodeDecodeError, json.JSONDecodeError) as err:
        msg = f"message is not UTF-8 JSON: {err}"
        raise ProtocolError(msg) from err
    if not isinstance(value, dict):
        msg = "message is not a JSON object"
        raise ProtocolError(msg)
    return value


def parse_request(payload: dict[str, JsonValue]) -> Request:
    """Validate a decoded request."""
    if payload.get("v") != PROTOCOL_VERSION:
        msg = f"unsupported protocol version {payload.get('v')!r}"
        raise ProtocolError(msg)
    cmd, args = payload.get("cmd"), payload.get("args", {})
    if not isinstance(cmd, str) or not cmd:
        msg = "request has no command"
        raise ProtocolError(msg)
    if not isinstance(args, dict):
        msg = "request arguments are not an object"
        raise ProtocolError(msg)
    return Request(cmd, args)


def _read_exact(sock: socket.socket, size: int) -> bytes:
    chunks: list[bytes] = []
    remaining = size
    while remaining:
        chunk = sock.recv(remaining)
        if not chunk:
            msg = "connection closed mid-message"
            raise ProtocolError(msg)
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def receive(sock: socket.socket) -> dict[str, JsonValue]:
    """Read one framed message from ``sock``."""
    (size,) = HEADER.unpack(_read_exact(sock, HEADER.size))
    if size > MAX_MESSAGE:
        msg = f"message of {size} bytes exceeds {MAX_MESSAGE}"
        raise ProtocolError(msg)
    return decode_body(_read_exact(sock, size))


def process_started(pid: int | str = "self", proc: Path = PROC) -> float | None:
    """When process ``pid`` started, on the boot clock in seconds (None when the kernel cannot say)."""
    try:
        stat = (proc / str(pid) / "stat").read_text(encoding="ascii")
    except OSError:
        return None
    fields = stat.rsplit(")", 1)[-1].split()  # the command name may contain spaces and parentheses
    try:
        return int(fields[_STAT_FIELD - 2]) / os.sysconf("SC_CLK_TCK")
    except IndexError, ValueError:
        return None


def call(path: Path, request: Request, timeout: float = DEFAULT_TIMEOUT_S) -> JsonValue:
    """Send ``request`` to the socket at ``path`` and return the result; RemoteError if it failed there.

    OSError (no such socket, refused, timeout) propagates so callers can tell "not running" from "failed".
    """
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(timeout)
        sock.connect(os.fspath(path))
        sock.sendall(encode({"v": PROTOCOL_VERSION, "cmd": request.cmd, "args": request.args}))
        reply = receive(sock)
    if reply.get("ok") is True:
        return reply.get("result")
    error = reply.get("error")
    raise RemoteError(error if isinstance(error, str) else "request failed")


def reply_ok(result: JsonValue = None) -> bytes:
    """A framed success reply."""
    return encode({"ok": True, "result": result})


def reply_error(message: str) -> bytes:
    """A framed failure reply."""
    return encode({"ok": False, "error": message})


@contextlib.contextmanager
def listening(path: Path) -> Iterator[socket.socket]:
    """A listening socket at ``path`` (mode 0600), removed again on exit.

    A stale socket left by a crashed process is replaced; a live one (something accepts connections) is an error,
    so two copies of a service never run at once.
    """
    if path.exists():
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
            try:
                probe.connect(os.fspath(path))
            except ConnectionRefusedError:
                path.unlink()
            else:
                msg = f"{path} is already served by another process"
                raise FileExistsError(msg)
    path.parent.mkdir(parents=True, exist_ok=True)
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    old_umask = os.umask(0o177)
    try:
        server.bind(os.fspath(path))
    finally:
        os.umask(old_umask)
    path.chmod(SOCKET_MODE)
    server.listen(LISTEN_BACKLOG)
    try:
        yield server
    finally:
        server.close()
        with contextlib.suppress(FileNotFoundError):
            path.unlink()


def dispatch(raw: dict[str, JsonValue], handlers: Mapping[str, Handler]) -> bytes:
    """The framed reply to one decoded request; handler errors become error replies."""
    try:
        request = parse_request(raw)
    except ProtocolError as err:
        return reply_error(str(err))
    handler = handlers.get(request.cmd)
    if handler is None:
        return reply_error(f"unknown command {request.cmd!r}")
    try:
        return reply_ok(handler(request.args))
    except (ValueError, LookupError, OSError) as err:
        return reply_error(f"{request.cmd}: {err}")


def answer_one(server: socket.socket, handlers: Mapping[str, Handler]) -> None:
    """Accept one client on ``server`` and answer its request."""
    conn, _ = server.accept()
    with conn:
        conn.settimeout(CLIENT_TIMEOUT_S)
        try:
            reply = dispatch(receive(conn), handlers)
        except (ProtocolError, OSError) as err:
            reply = reply_error(str(err))
        with contextlib.suppress(OSError):  # the client gave up waiting; nothing else to tell it
            conn.sendall(reply)
