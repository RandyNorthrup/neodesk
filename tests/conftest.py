"""Shared fixtures: an isolated XDG environment so tests never touch the real home folder."""

from typing import TYPE_CHECKING

import pytest

from neodesk import paths

if TYPE_CHECKING:
    from pathlib import Path


@pytest.fixture
def xdg_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> paths.XdgDirs:
    """HOME and every XDG variable pointing into a fresh temporary tree."""
    home = tmp_path / "home"
    runtime = tmp_path / "run"
    home.mkdir()
    runtime.mkdir(mode=0o700)
    monkeypatch.setenv("HOME", str(home))
    for var in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    return paths.resolve()
