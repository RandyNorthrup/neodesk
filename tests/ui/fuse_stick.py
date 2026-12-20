# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A slow USB stick that can be pulled out: a FUSE filesystem in a private mount namespace, for File Explorer's tests.

``python fuse_stick.py MOUNT_POINT PULL READY`` mounts itself on MOUNT_POINT (the caller is root in its own user
namespace, so nothing of the machine is mounted), makes READY once it answers, and takes a moment over each write, as a
stick does. When PULL is there it exits at once with requests still waiting: the kernel fails those, and every later
one, with an input/output error, as it does for a drive that is gone. It then unmounts it, as udisks does, and takes
READY away.

It keeps names and sizes only (what is written is not read back), and speaks the kernel's own protocol
(``linux/fuse.h``, 7.31), so no FUSE library is needed.
"""

import ctypes
import errno
import os
import select
import stat
import struct
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

WRITE_S = 0.01  # one write (up to MAX_WRITE): about 12 MB/s
MAX_WRITE = 128 * 1024
REQUEST_BYTES = MAX_WRITE + 4096
POLL_MS = 5
MS_NOSUID_NODEV = 2 | 4
MNT_DETACH = 2
ROOT = 1
BLOCK = 4096
BLOCKS = 1 << 20  # 4 GiB: room for what is copied
IN = struct.Struct("<IIQQIIII")
OUT = struct.Struct("<IiQ")
ATTR = struct.Struct("<QQQQQQIIIIIIIIII")
NO_REPLY = {2, 36, 42}  # FORGET, INTERRUPT, BATCH_FORGET
MODE_VALID, SIZE_VALID = 1, 8  # SETATTR's valid bits
BIG_WRITES, MAX_PAGES = 1 << 5, 1 << 22  # INIT's flags: more than a page at a time
NO_REPLACE = 1  # RENAME2's flag
OPENED = struct.pack("<QII", 0, 0, 0)
KIND = "NEODESK_TEST_STICK_KIND"  # the mount's type, "fuse" unless the test says otherwise
FREE = "NEODESK_TEST_STICK_FREE"  # the blocks it says are free, all of them unless the test says otherwise


class FailedError(Exception):
    """An errno to answer with."""

    def __init__(self, number: int) -> None:
        super().__init__(number)
        self.number = number


@dataclass
class Node:
    """A file or folder."""

    ino: int
    mode: int
    size: int = 0
    children: dict[bytes, int] = field(default_factory=dict)


class Stick:
    """The filesystem: each request's answer by its operation number."""

    def __init__(self) -> None:
        self.nodes = {ROOT: Node(ROOT, stat.S_IFDIR | 0o755)}
        self.next = ROOT + 1
        self.handlers = {
            1: self.lookup, 3: self.getattr, 4: self.setattr, 9: self.mkdir, 10: self.remove, 11: self.remove,
            12: self.rename, 14: self.opened, 16: self.write, 17: self.statfs, 18: self.done, 20: self.done,
            25: self.done, 26: self.start, 27: self.opened, 28: self.readdir, 29: self.done, 30: self.done,
            35: self.create, 45: self.rename2,
        }  # fmt: skip

    def attr(self, node: Node) -> bytes:
        now = int(time.time())
        links = 2 if stat.S_ISDIR(node.mode) else 1
        blocks = (node.size + 511) // 512
        return ATTR.pack(
            node.ino, node.size, blocks, now, now, now, 0, 0, 0, node.mode, links, os.getuid(), os.getgid(), 0, BLOCK, 0
        )

    def entry(self, node: Node) -> bytes:
        return struct.pack("<QQQQII", node.ino, 0, 0, 0, 0, 0) + self.attr(node)

    def add(self, parent: int, name: bytes, mode: int) -> Node:
        if name in self.nodes[parent].children:
            raise FailedError(errno.EEXIST)
        node = Node(self.next, mode)
        self.next += 1
        self.nodes[node.ino] = node
        self.nodes[parent].children[name] = node.ino
        return node

    def start(self, _node: int, body: bytes) -> bytes:
        major, _minor, readahead = struct.unpack_from("<III", body)
        flags = BIG_WRITES | MAX_PAGES
        pages = MAX_WRITE // BLOCK
        return struct.pack("<IIIIHHIIHHI28x", major, 31, readahead, flags, 1, 1, MAX_WRITE, 1, pages, 0, 0)

    def lookup(self, node: int, body: bytes) -> bytes:
        found = self.nodes[node].children.get(body.rstrip(b"\0"))
        if found is None:
            raise FailedError(errno.ENOENT)
        return self.entry(self.nodes[found])

    def getattr(self, node: int, _body: bytes) -> bytes:
        return struct.pack("<QII", 0, 0, 0) + self.attr(self.nodes[node])

    def setattr(self, node: int, body: bytes) -> bytes:
        valid, _pad, _fh, size = struct.unpack_from("<IIQQ", body)
        if valid & SIZE_VALID:
            self.nodes[node].size = size
        if valid & MODE_VALID:
            (mode,) = struct.unpack_from("<I", body, 68)
            self.nodes[node].mode = stat.S_IFMT(self.nodes[node].mode) | stat.S_IMODE(mode)
        return self.getattr(node, b"")

    def mkdir(self, node: int, body: bytes) -> bytes:
        (mode,) = struct.unpack_from("<I", body)
        if body[8:].startswith(b".Trash"):
            raise FailedError(errno.EPERM)  # some sticks' filesystems keep no Recycle Bin, which only trying tells
        return self.entry(self.add(node, body[8:].rstrip(b"\0"), stat.S_IFDIR | stat.S_IMODE(mode)))

    def create(self, node: int, body: bytes) -> bytes:
        _flags, mode = struct.unpack_from("<II", body)
        return self.entry(self.add(node, body[16:].rstrip(b"\0"), stat.S_IFREG | stat.S_IMODE(mode))) + OPENED

    def remove(self, node: int, body: bytes) -> bytes:
        if self.nodes[node].children.pop(body.rstrip(b"\0"), None) is None:
            raise FailedError(errno.ENOENT)
        return b""

    def move(self, node: int, target: int, names: bytes, *, replace: bool) -> bytes:
        old, new = names.split(b"\0")[:2]
        if not replace and new in self.nodes[target].children:
            raise FailedError(errno.EEXIST)
        self.nodes[target].children[new] = self.nodes[node].children.pop(old)
        return b""

    def rename(self, node: int, body: bytes) -> bytes:
        (target,) = struct.unpack_from("<Q", body)
        return self.move(node, target, body[8:], replace=True)

    def rename2(self, node: int, body: bytes) -> bytes:
        target, flags = struct.unpack_from("<QI", body)
        return self.move(node, target, body[16:], replace=not flags & NO_REPLACE)

    def write(self, node: int, body: bytes) -> bytes:
        _fh, offset, size = struct.unpack_from("<QQI", body)
        time.sleep(WRITE_S)
        self.nodes[node].size = max(self.nodes[node].size, offset + size)
        return struct.pack("<II", size, 0)

    def statfs(self, _node: int, _body: bytes) -> bytes:
        free = int(os.environ.get(FREE, str(BLOCKS)))
        return struct.pack("<QQQQQIII28x", BLOCKS, free, free, BLOCKS, BLOCKS, BLOCK, 255, BLOCK)

    def opened(self, _node: int, _body: bytes) -> bytes:
        return OPENED

    def unsupported(self, _node: int, _body: bytes) -> bytes:
        raise FailedError(errno.ENOSYS)

    def done(self, _node: int, _body: bytes) -> bytes:
        return b""

    def readdir(self, node: int, body: bytes) -> bytes:
        _fh, offset, size = struct.unpack_from("<QQI", body)
        out = b""
        for place, (name, ino) in enumerate(self.nodes[node].children.items()):
            kind = stat.S_IFMT(self.nodes[ino].mode) >> 12
            entry = struct.pack("<QQII", ino, place + 1, len(name), kind) + name
            entry += b"\0" * (-len(entry) % 8)
            if place < offset:
                continue
            if len(out) + len(entry) > size:
                break
            out += entry
        return out

    def answer(self, request: bytes) -> bytes | None:
        _length, operation, unique, node = IN.unpack_from(request)[:4]
        if operation in NO_REPLY:
            return None
        try:
            body = self.handlers.get(operation, self.unsupported)(node, request[IN.size :])
        except FailedError as err:
            return OUT.pack(OUT.size, -err.number, unique)
        return OUT.pack(OUT.size + len(body), 0, unique) + body


def main() -> int:
    """Mount, serve until pulled, unmount."""
    point, pull, ready = sys.argv[1:4]
    device = os.open("/dev/fuse", os.O_RDWR | os.O_CLOEXEC)
    libc = ctypes.CDLL(None, use_errno=True)
    options = f"fd={device},rootmode=40000,user_id={os.getuid()},group_id={os.getgid()},allow_other".encode()
    kind = os.environ.get(KIND, "fuse").encode()  # "fuse.vfat": a stick the mount table says is FAT
    if libc.mount(b"stick", os.fsencode(point), kind, MS_NOSUID_NODEV, options) != 0:
        sys.stderr.write(f"mount: {os.strerror(ctypes.get_errno())}\n")
        return 1
    stick = Stick()
    Path(ready).touch()
    poll = select.poll()
    poll.register(device, select.POLLIN)
    while not Path(pull).exists():
        if poll.poll(POLL_MS):
            try:
                answer = stick.answer(os.read(device, REQUEST_BYTES))
            except OSError:
                break  # unmounted from outside
            if answer is not None:
                os.write(device, answer)
    os.close(device)  # the connection goes with it: every request fails from here on
    libc.umount2(os.fsencode(point), MNT_DETACH)
    Path(point).rmdir()
    Path(ready).unlink()  # the stick is gone
    return 0


if __name__ == "__main__":
    sys.exit(main())
