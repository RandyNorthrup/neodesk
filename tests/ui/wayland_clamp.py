# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A Wayland proxy that binds each global at no more than the version the compositor offers.

Hyprland 0.57's Wayland backend binds ``xdg_wm_base`` at version 6 whatever its host offers, and the test's headless
Sway (1.12) offers 5, so Hyprland could not run nested in it (``invalid version for global xdg_wm_base``). Between
the two, this proxy passes every message and file descriptor through unchanged, except a ``wl_registry.bind`` asking
for a newer version than the compositor advertised, which asks for the advertised one. Nothing Hyprland uses from
version 6 is sent by a client (version 6 only adds an event the compositor may send).
"""

import array
import contextlib
import os
import selectors
import socket
import struct
import threading
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterator

DISPLAY_ID = 1  # wl_display
GET_REGISTRY = 1  # wl_display.get_registry
BIND = 0  # wl_registry.bind (a request)
GLOBAL = 0  # wl_registry.global (an event)
HEADER = struct.Struct("<II")  # object id, then size << 16 | opcode
WORD = struct.Struct("<I")
MAX_FDS = 28  # libwayland's limit per message batch
READ_BYTES = 65536
OPCODE_MASK = 0xFFFF
SIZE_SHIFT = 16
ALIGN = 3


def _string_end(message: bytes | bytearray, at: int) -> int:
    """Where the word after a wire string starting at ``at`` begins."""
    length: int = WORD.unpack_from(message, at)[0]
    return at + WORD.size + ((length + ALIGN) & ~ALIGN)


class _Connection:
    """One client's connection and its compositor connection, relayed both ways."""

    def __init__(self, client: socket.socket, upstream: socket.socket) -> None:
        self.client, self.upstream = client, upstream
        self.registries: set[int] = set()
        self.advertised: dict[int, int] = {}  # global name -> version
        self.buffers = {client: bytearray(), upstream: bytearray()}
        self.fds: dict[socket.socket, list[int]] = {client: [], upstream: []}

    def relay(self, stop: threading.Event) -> None:
        with selectors.DefaultSelector() as selector:
            selector.register(self.client, selectors.EVENT_READ)
            selector.register(self.upstream, selectors.EVENT_READ)
            while not stop.is_set():
                for key, _ in selector.select(timeout=0.2):
                    source = key.fileobj
                    if not isinstance(source, socket.socket) or not self._pass(source):
                        return

    def _pass(self, source: socket.socket) -> bool:
        """Relay what ``source`` sent (whole messages, with their file descriptors); False once it is closed."""
        data = self._receive(source)
        if not data:
            return False
        buffer = self.buffers[source]
        buffer += data
        out = bytearray()
        while len(buffer) >= HEADER.size:
            size = HEADER.unpack_from(buffer)[1] >> SIZE_SHIFT
            if len(buffer) < size:
                break
            message = bytearray(buffer[:size])
            del buffer[:size]
            self._look(message, from_client=source is self.client)
            out += message
        return not out or self._send(source, bytes(out))

    def _receive(self, source: socket.socket) -> bytes:
        """What ``source`` sent (empty once it is closed); its file descriptors wait for the next message out."""
        fds = array.array("i")
        try:
            data, ancillary, _flags, _address = source.recvmsg(READ_BYTES, socket.CMSG_LEN(MAX_FDS * fds.itemsize))
        except OSError:
            return b""
        for level, kind, payload in ancillary:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                fds.frombytes(payload[: len(payload) - len(payload) % fds.itemsize])
        self.fds[source].extend(fds)
        return data

    def _send(self, source: socket.socket, out: bytes) -> bool:
        target = self.upstream if source is self.client else self.client
        pending, self.fds[source] = self.fds[source], []
        try:
            if pending:
                target.sendmsg([out], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", pending))])
            else:
                target.sendall(out)
        except OSError:
            return False
        finally:
            for fd in pending:
                os.close(fd)
        return True

    def _look(self, message: bytearray, *, from_client: bool) -> None:
        sender, word = HEADER.unpack_from(message)
        opcode = word & OPCODE_MASK
        if from_client and sender == DISPLAY_ID and opcode == GET_REGISTRY:
            self.registries.add(WORD.unpack_from(message, HEADER.size)[0])
        elif sender in self.registries and opcode == (BIND if from_client else GLOBAL):
            name = WORD.unpack_from(message, HEADER.size)[0]
            at = _string_end(message, HEADER.size + WORD.size)  # past the interface's name: its version
            version = WORD.unpack_from(message, at)[0]
            if not from_client:
                self.advertised[name] = version
            elif version > self.advertised.get(name, version):
                WORD.pack_into(message, at, self.advertised[name])

    def close(self) -> None:
        for end in (self.client, self.upstream):
            with contextlib.suppress(OSError):
                end.close()
        for pending in self.fds.values():
            for fd in pending:
                os.close(fd)


@contextlib.contextmanager
def clamping(listen: Path, upstream: Path) -> Iterator[None]:
    """Serve ``listen`` as the compositor at ``upstream``, bind versions clamped, until the block ends."""
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(str(listen))
    server.listen()
    server.settimeout(0.2)
    stop = threading.Event()
    connections: list[_Connection] = []
    threads: list[threading.Thread] = []

    def accept() -> None:
        while not stop.is_set():
            try:
                client, _ = server.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            client.settimeout(None)
            up = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            up.connect(str(upstream))
            connection = _Connection(client, up)
            connections.append(connection)
            thread = threading.Thread(target=connection.relay, args=(stop,), name="wayland-clamp", daemon=True)
            threads.append(thread)
            thread.start()

    acceptor = threading.Thread(target=accept, name="wayland-clamp-accept", daemon=True)
    acceptor.start()
    try:
        yield
    finally:
        stop.set()
        acceptor.join()
        for thread in threads:
            thread.join()
        for connection in connections:
            connection.close()
        server.close()
        listen.unlink(missing_ok=True)
