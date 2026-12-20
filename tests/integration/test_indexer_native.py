# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native file index: schema, Unicode search, clean WAL checkpoint, and framed socket protocol."""

import functools
import os
import socket
import sqlite3
import struct
from pathlib import Path

import pytest

from tests import index_seed
from tests.integration.indexer_scenario import START_TIMEOUT_S, Service, cli, ready
from tests.neodesk import ipc, paths
from tests.neodesk.config_write import write_config

pytestmark = pytest.mark.integration

TIMING = "last_scan_s"
TREE = [
    "Documents/tax-return-2026.pdf",
    "Documents/Résumé final.docx",
    "Documents/ΣΊΣΥΦΟΣ.txt",
    "Documents/İstanbul notes.md",
    "Documents/100%_done.txt",
    "Documents/deep/er/and/deeper/plan.txt",
    "Pictures/Holiday (1).JPG",
    "code/app/main.rs",
    "code/app/node_modules/lib/index.js",
    "code/app/target/CACHEDIR.TAG",
    "code/app/target/debug/app",
    "Private/diary.txt",
    ".hidden/secret-plan.txt",
]


@pytest.fixture
def tree(xdg_env: paths.XdgDirs) -> paths.XdgDirs:
    for rel in TREE:
        path = xdg_env.home / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(rel)
    (xdg_env.home / "Documents" / "link-to-code").symlink_to(xdg_env.home / "code")
    os.close(os.open(os.fsencode(xdg_env.home / "Documents") + b"/not-\xff-utf8", os.O_CREAT | os.O_WRONLY, 0o600))
    write_config(xdg_env.config_file, {("search", "excluded_folders"): ["~/Private"]})
    return xdg_env


def build(dirs: paths.XdgDirs, log: Path) -> Path:
    """Index the home folder once with the native indexer and stop cleanly."""
    cache_home = dirs.home / ".cache-native"
    with Service("native", dirs, log, cache_home) as service:
        pass
    assert service.returncode == 0, service.text()
    assert not service.db.with_name(service.db.name + "-wal").exists(), "closed cleanly: the log was checkpointed"
    return cache_home


def test_native_indexer_builds_clean_schema_and_answers_unicode_queries(tree: paths.XdgDirs, tmp_path: Path) -> None:
    cache = build(tree, tmp_path / "native.log")
    db = cache / paths.APP_NAME / index_seed.DB_NAME
    with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
        assert conn.execute("PRAGMA user_version").fetchone() == (0,)
        rows = conn.execute("SELECT name FROM entries ORDER BY path").fetchall()
    assert len(rows) > len(TREE) // 2
    for query, expect_hit in (
        ("tax", True),
        ("résumé", True),
        ("σίσυφο", True),
        ("plan", True),
        ("100%", True),
        ("holiday 1", True),
        ("main", True),
        ("nothing-like-this", False),
    ):
        res = cli("native", "indexer", "search", query, cache_home=cache)
        assert res.returncode == 0, res.stderr
        assert bool(res.stdout.strip()) is expect_hit, (query, res.stdout)
    with Service("native", tree, tmp_path / "native-restart.log", cache) as service:
        assert "corrupt" not in service.text()
    assert not list(cache.rglob("*.corrupt"))


def exchange(path: Path, frame: bytes) -> bytes:
    """Send raw bytes to a socket and read its whole answer."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(ipc.DEFAULT_TIMEOUT_S)
        sock.connect(os.fspath(path))
        sock.sendall(frame)
        sock.shutdown(socket.SHUT_WR)
        chunks = []
        while chunk := sock.recv(65536):
            chunks.append(chunk)
    return b"".join(chunks)


def framed(body: bytes) -> bytes:
    return struct.pack(">I", len(body)) + body


def decode(raw: bytes) -> object:
    if len(raw) < ipc.HEADER.size:
        return raw
    reply = ipc.decode_body(raw[ipc.HEADER.size :])
    result = reply.get("result")
    if isinstance(result, dict) and TIMING in result:
        assert isinstance(result[TIMING], float)
        result[TIMING] = "<seconds>"
    return reply


def test_the_socket_handles_valid_and_malformed_requests(tree: paths.XdgDirs, tmp_path: Path) -> None:
    cache_home = tree.home / ".cache-native"
    with Service("native", tree, tmp_path / "native.log", cache_home) as service:
        sock = tree.socket("indexer")
        assert decode(exchange(sock, framed(b'{"v":1,"cmd":"status","args":{}}'))) == {
            "ok": True,
            "result": {"files": 9, "folders": 10, "watched": 9, TIMING: "<seconds>"},
        }
        assert decode(exchange(sock, framed(b'{"v":1,"cmd":"rebuild","args":{"ignored":true}}'))) == {
            "ok": True,
            "result": "rebuilding",
        }
        service.wait_for(functools.partial(ready, service.db), START_TIMEOUT_S)
        for bad in (
            framed(b'{"v":1,"cmd":"search","args":{"q":"tax"}}'),
            framed(b'{"v":2,"cmd":"status"}'),
            framed(b'{"v":1,"cmd":""}'),
            framed(b'{"v":1,"cmd":"status","args":[]}'),
            framed(b"[1, 2]"),
            framed(b"not json"),
            framed(b'{"v":1,"cmd":"caf\\u00e9"}'),
            struct.pack(">I", ipc.MAX_MESSAGE + 1),
            b"\x00\x00",
        ):
            raw = exchange(sock, bad)
            if raw:
                reply = decode(raw)
                assert isinstance(reply, dict), (bad, reply)
                assert reply.get("ok") is False, (bad, reply)
    assert service.returncode == 0, service.text()
