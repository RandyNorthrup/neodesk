"""Shared fixtures: an isolated XDG environment so tests never touch the real home folder."""

import os
import shutil
import subprocess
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


# Tools that change the running desktop. Tests use fakes for them; a test that reaches the real one would change
# the developer's own session (it happened: the icon and GTK themes were switched by a test whose fake runner
# was never used). Each is shadowed by a stub that fails loudly instead.
DESKTOP_TOOLS = (
    "gsettings",
    "dconf",
    "makoctl",
    "hyprctl",
    "systemctl",
    "systemd-run",
    "loginctl",
    "wpctl",
    "pactl",
    "nmcli",
    "brightnessctl",
    "rfkill",
    "notify-send",
    "swaymsg",
    "powerprofilesctl",
    "timedatectl",
    "localectl",
)
GUARD_EXIT = 97


@pytest.fixture(autouse=True)
def _never_touch_the_real_desktop(tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch) -> None:
    """GSettings in memory, and stubs in front of every desktop-changing tool, for every test and its children."""
    stubs = tmp_path_factory.getbasetemp() / "desktop-tool-stubs"
    if not stubs.is_dir():
        stubs.mkdir()
        for tool in DESKTOP_TOOLS:
            stub = stubs / tool
            stub.write_text(
                f'#!/bin/sh\necho "test tried to run the real {tool} $*" >&2\nexit {GUARD_EXIT}\n', encoding="utf-8"
            )
            stub.chmod(0o755)
    monkeypatch.setenv("GSETTINGS_BACKEND", "memory")
    monkeypatch.setenv("PATH", f"{stubs}{os.pathsep}{os.environ.get('PATH', '')}")


ROOT = Path(__file__).resolve().parents[1]
BUILD_TIMEOUT_S = 1800


@pytest.fixture(scope="session")
def native_built() -> None:
    """``cargo build`` of the native desktop process, the command and the test input (up to date: seconds)."""
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "neodesk", "-p", "neodesk-shell", "--bins", "--example", "test_input"],  # noqa: S607
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )
