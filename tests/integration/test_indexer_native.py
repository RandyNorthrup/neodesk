"""The native file index is the Python reference's, file and protocol alike.

The Python launcher reads the index until it is native too, so the native indexer must write the same database:
built from the same tree, the two files are identical byte for byte, and each implementation reads the other's.
The socket answers every request (and every malformed one) exactly as the reference does.
"""

import functools
import os
import socket
import sqlite3
import struct
from pathlib import Path

import pytest

from neodesk import config, ipc, paths
from neodesk.indexer import store
from tests.integration.indexer_scenario import START_TIMEOUT_S, Service, cli, ready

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
    os.close(os.open(os.fsencode(xdg_env.home / "Documents") + b"/not-\xff-utf8", os.O_CREAT | os.O_WRONLY, 0o644))
    cfg = config.with_value(config.DEFAULT, "search", "excluded_folders", ("~/Private",))
    config.write(cfg, xdg_env.config_file)
    return xdg_env


def build(implementation: str, dirs: paths.XdgDirs, log: Path) -> Path:
    """Index the home folder once with ``implementation`` and stop; the index's folder (hidden, so not indexed)."""
    cache_home = dirs.home / f".cache-{implementation}"
    with Service(implementation, dirs, log, cache_home) as service:
        pass
    assert service.returncode == 0, service.text()
    assert not service.db.with_name(service.db.name + "-wal").exists(), "closed cleanly: the log was checkpointed"
    return cache_home


def test_both_build_the_same_file_byte_for_byte(tree: paths.XdgDirs, tmp_path: Path) -> None:
    python = build("python", tree, tmp_path / "python.log") / paths.APP_NAME / store.DB_NAME
    native = build("native", tree, tmp_path / "native.log") / paths.APP_NAME / store.DB_NAME
    with sqlite3.connect(python) as conn:
        rows = conn.execute("SELECT * FROM entries ORDER BY rowid").fetchall()
        assert len(rows) > len(TREE) // 2, "the tree was indexed"
    assert native.read_bytes() == python.read_bytes()


def facts(db: Path) -> dict[str, object]:
    """Everything the launcher depends on, read through Python's sqlite3."""
    with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
        return {
            "schema": conn.execute("SELECT type, name, sql FROM sqlite_master ORDER BY name").fetchall(),
            "user_version": conn.execute("PRAGMA user_version").fetchone(),
            "application_id": conn.execute("PRAGMA application_id").fetchone(),
            "journal_mode": conn.execute("PRAGMA journal_mode").fetchone(),
            "entries": conn.execute("SELECT * FROM entries ORDER BY path").fetchall(),
            "meta": conn.execute("SELECT * FROM meta").fetchall(),
        }


def test_each_reads_the_index_the_other_built(tree: paths.XdgDirs, tmp_path: Path) -> None:
    python_cache = build("python", tree, tmp_path / "python.log")
    native_cache = build("native", tree, tmp_path / "native.log")
    python_db = python_cache / paths.APP_NAME / store.DB_NAME
    native_db = native_cache / paths.APP_NAME / store.DB_NAME
    assert facts(native_db) == facts(python_db)
    assert facts(native_db)["user_version"] == (0,)
    for query in ("tax", "résumé", "σίσυφος", "plan", "100%", "holiday 1", "main", "nothing-like-this"):
        assert store.search(native_db, query) == store.search(python_db, query), "the Python launcher's query"
        ours = cli("native", "indexer", "search", query, cache_home=python_cache)
        reference = cli("python", "indexer", "search", query, cache_home=native_cache)
        assert (ours.returncode, ours.stdout, ours.stderr) == (reference.returncode, reference.stdout, reference.stderr)
    with Service("native", tree, tmp_path / "native-on-python.log", python_cache) as service:
        assert "corrupt" not in service.text()
    with Service("python", tree, tmp_path / "python-on-native.log", native_cache) as service:
        assert "corrupt" not in service.text()
    assert not list(python_cache.rglob("*.corrupt")), "neither moved the other's index aside"
    assert not list(native_cache.rglob("*.corrupt"))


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


# The JSON decoder's own wording after "message is not UTF-8 JSON: " is serde_json's in the native core, Python's
# json module's in the reference (a known difference of neodesk-core's protocol layer): only the prefix is compared.
NOT_JSON = framed(b"not json")
REQUESTS = [
    framed(b'{"v":1,"cmd":"status","args":{}}'),
    framed(b'{"v":1,"cmd":"status"}'),
    framed(b'{"v":1,"cmd":"rebuild","args":{"ignored":true}}'),
    framed(b'{"v":1,"cmd":"search","args":{"q":"tax"}}'),
    framed(b'{"v":2,"cmd":"status"}'),
    framed(b'{"v":1,"cmd":""}'),
    framed(b'{"v":1,"cmd":"status","args":[]}'),
    framed(b"[1, 2]"),
    NOT_JSON,
    framed(b'{"v":1,"cmd":"caf\\u00e9"}'),
    struct.pack(">I", ipc.MAX_MESSAGE + 1),
    b"\x00\x00",
]


@pytest.fixture
def replies(tree: paths.XdgDirs, tmp_path: Path) -> dict[str, list[bytes]]:
    """Each implementation's raw answers to REQUESTS, timings set aside."""
    answers: dict[str, list[bytes]] = {}
    for implementation in ("python", "native"):
        cache_home = tree.home / f".cache-{implementation}"  # each starts from no index
        with Service(implementation, tree, tmp_path / f"{implementation}.log", cache_home) as service:
            answers[implementation] = []
            for frame in REQUESTS:
                raw = exchange(tree.socket("indexer"), frame)
                answers[implementation].append(raw)
                if frame == REQUESTS[2]:  # the rebuild: wait for it, so the next status counts the same
                    service.wait_for(functools.partial(ready, service.db), START_TIMEOUT_S)
        assert service.returncode == 0, service.text()
    return answers


def without_timing(raw: bytes) -> object:
    if len(raw) < ipc.HEADER.size:
        return raw
    reply = ipc.decode_body(raw[ipc.HEADER.size :])
    result = reply.get("result")
    if isinstance(result, dict) and TIMING in result:
        assert isinstance(result[TIMING], float)
        result[TIMING] = "<seconds>"
    return reply


def test_the_socket_answers_as_the_reference_does(replies: dict[str, list[bytes]]) -> None:
    for frame, ours, reference in zip(REQUESTS, replies["native"], replies["python"], strict=True):
        if frame == NOT_JSON:
            prefix = b"message is not UTF-8 JSON: "
            assert prefix in ours, ours
            assert prefix in reference, reference
            continue
        assert without_timing(ours) == without_timing(reference), frame
        if b"status" not in frame:
            assert ours == reference, f"byte for byte: {frame!r}"
    status = without_timing(replies["native"][0])
    assert status == {"ok": True, "result": {"files": 9, "folders": 10, "watched": 9, TIMING: "<seconds>"}}
