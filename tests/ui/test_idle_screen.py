# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The DPMS dispatchers used by NeoDesk's native idle manager set the screen's state on Hyprland, whatever it was.

Run on the real Hyprland nested in the headless Sway: Hyprland's ``dpms`` dispatcher toggles for any argument but a
table, so ``dpms("on")`` after a wake with the screen on turned it off. The dispatchers are read directly from
``crates/neodesk-services/src/idle.rs``.
"""

import json
import re
import subprocess
from pathlib import Path

import pytest

from tests.ui.hyprland_nest import HYPRCTL, Nest, nested_hyprland
from tests.ui.shell_driver import wait_for

pytestmark = [pytest.mark.ui, pytest.mark.gpu]
IDLE_SOURCE = Path(__file__).parents[2] / "crates" / "neodesk-services" / "src" / "idle.rs"


def dispatcher(name: str) -> str:
    """Read a Rust string constant ``name`` from ``crates/neodesk-services/src/idle.rs``."""
    text = IDLE_SOURCE.read_text(encoding="utf-8")
    match = re.search(rf'pub const {name}: &str = "(.*)";', text)
    assert match is not None, f"constant {name} not found in {IDLE_SOURCE}"
    return match.group(1).replace('\\"', '"')


def powered(nest: Nest) -> list[bool]:
    return [m["dpmsStatus"] for m in json.loads(nest.hyprctl("monitors", "-j"))]


def run(nest: Nest, disp: str) -> None:
    """Run ``hyprctl dispatch <disp>`` against the nested Hyprland instance."""
    assert HYPRCTL is not None, "hyprctl is not installed"
    env = nest.env | {"PATH": f"{Path(HYPRCTL).parent}:{nest.env['PATH']}"}
    subprocess.run([HYPRCTL, "dispatch", disp], env=env, check=True, capture_output=True, timeout=10)  # noqa: S603


def test_the_screen_goes_off_and_on_and_stays_so_when_told_again(tmp_path: Path) -> None:
    off = dispatcher("DPMS_OFF_DISPATCHER")
    on = dispatcher("DPMS_ON_DISPATCHER")
    with nested_hyprland(tmp_path) as nest:
        assert powered(nest) == [True]
        for told, want, why in (
            (on, [True], "awake again with the screen on: it stays on"),
            (off, [False], "idle: off"),
            (off, [False], "idle again: still off"),
            (on, [True], "in use again: on"),
            (on, [True], "told again: still on"),
            (off, [False], "idle: off"),
            (on, [True], "awake again with the screen off: on"),
        ):
            run(nest, told)
            assert wait_for(lambda want=want: powered(nest) == want), f"{why}: {powered(nest)}"  # type: ignore[misc]
