"""Fixtures shared by unit tests of several Settings pages."""

import os
from pathlib import Path

import pytest

from neodesk import paths
from neodesk.compositor.hyprland_settings import LuaValue, Store
from neodesk.settings.backends import keyboard as kb
from tests.unit.keyboard_data import LST, USER_LUA


@pytest.fixture
def keyboard_setup(xdg_env: paths.XdgDirs, tmp_path: Path) -> tuple[kb.Keyboard, Store, list[str], list[int]]:
    hypr_dir = xdg_env.config_home / "hypr"
    hypr_dir.mkdir(parents=True)
    (hypr_dir / "hyprland.lua").write_text(USER_LUA, encoding="utf-8")
    lst = tmp_path / "evdev.lst"
    lst.write_text(LST, encoding="utf-8")
    applied: list[str] = []
    reloads: list[int] = []
    store = Store(xdg_env, applied.append, lambda: reloads.append(1))
    live: dict[str, LuaValue] = {
        "input:kb_layout": "us",
        "input:repeat_delay": 600,
        "input:kb_options": "ctrl:swapcaps",
    }

    def running(name: str) -> LuaValue | None:  # what the running Hyprland reports
        return live.get(name)

    keyboard = kb.Keyboard(store, running, hypr_dir / "hyprland.lua", lst)
    return keyboard, store, applied, reloads


@pytest.fixture
def fake_systemd_run(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A systemd-run that records its arguments and runs the command (the real one would reach the user manager)."""
    folder = tmp_path / "fake-bin"
    folder.mkdir()
    record = tmp_path / "systemd-run.args"
    script = folder / "systemd-run"
    script.write_text(
        f'#!/bin/sh\nprintf "%s\\0" "$@" > {record}\nwhile [ "$1" != "--" ]; do shift; done; shift\nexec "$@"\n',
        encoding="utf-8",
    )
    script.chmod(0o755)
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")
    return record
