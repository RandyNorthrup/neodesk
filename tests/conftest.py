"""Shared fixtures: an isolated XDG environment so tests never touch the real home folder."""

import shutil
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk import paths

if TYPE_CHECKING:
    from collections.abc import Iterator

SOCKET_ROOT = "/tmp"  # noqa: S108 - private 0700 folders made with mkdtemp; socket paths must stay under 108 bytes


@pytest.fixture
def xdg_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[paths.XdgDirs]:
    """HOME and every XDG variable pointing into a fresh temporary tree."""
    home = tmp_path / "home"
    home.mkdir()
    runtime = Path(tempfile.mkdtemp(prefix="nd-run-", dir=SOCKET_ROOT))
    monkeypatch.setenv("HOME", str(home))
    for var in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    yield paths.resolve()
    shutil.rmtree(runtime, ignore_errors=True)


@pytest.fixture
def socket_dir() -> Iterator[Path]:
    """A private folder with a short path, for programs that put sockets in TMPDIR or XDG_RUNTIME_DIR."""
    folder = Path(tempfile.mkdtemp(prefix="nd-run-", dir=SOCKET_ROOT))
    yield folder
    shutil.rmtree(folder, ignore_errors=True)
