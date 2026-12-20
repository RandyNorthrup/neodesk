# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The desktop process's start: the icon theme is indexed beside the main thread, once.

With the owner's icon theme (Papirus-Dark and the themes it inherits), GTK's first icon lookup indexes about 470 ms
of icons (perf, on the owner's machine). The process makes that lookup on a worker while the main thread makes the
surfaces (src/preload.rs), and GTK's application start-up must not throw the index away and make it again on the
main thread (it would, by adding the application's resource path to the icon theme).
"""

import re
from pathlib import Path

import pytest

from tests.idle import require_idle
from tests.ui import volumes
from tests.ui.shell_driver import running, wait_for

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

MARK = re.compile(r"start \+([0-9.]+) ms (.*)")
STARTUP_MS = 50  # GTK's application start-up after serving, without indexing the theme (it took 390 ms with it)


def marks(log: str) -> dict[str, float]:
    """Each start-up mark's first time, in ms after the process started."""
    found: dict[str, float] = {}
    for at, what in MARK.findall(log):
        found.setdefault(what, float(at))
    return found


def test_the_icon_theme_is_indexed_on_a_worker_and_not_again(tmp_path: Path) -> None:
    require_idle("the time GTK's start-up takes")
    volumes.desktop_settings(tmp_path / "home")
    env = {"NEODESK_TRACE": "1", "XDG_DATA_DIRS": f"{tmp_path / 'data'}:{volumes.DATA_DIRS}"}
    with running(tmp_path, extra_env=env) as shell:
        assert wait_for(lambda: "main loop running" in shell.output()), "it runs"
        found = marks(shell.output())
    assert "icon theme indexed (on a worker)" in found, found
    assert found["icon theme indexed (on a worker)"] <= found["main loop running"], "before the main loop runs"
    took = found["GTK's application start-up"] - found["serving"]
    assert took < STARTUP_MS, f"GTK's start-up took {took:.0f} ms: it indexed the icon theme again"
