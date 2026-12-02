"""The screen commands Settings writes for hypridle set the screen's state on Hyprland, whatever it was.

Run, as hypridle runs them (through a shell), on the real Hyprland nested in the headless Sway: Hyprland's ``dpms``
dispatcher toggles for any argument but a table, so ``dpms("on")`` after a wake with the screen on turned it off. The
commands are read from the configuration Settings writes; the native one writes the same text (tests/conformance).
"""

import json
import re
import subprocess
from pathlib import Path

import pytest

from tests.ui.hyprland_nest import HYPRCTL, Nest, nested_hyprland
from tests.ui.shell_driver import wait_for

pytestmark = [pytest.mark.ui, pytest.mark.gpu]
SYSTEM_CASES = Path(__file__).parents[1] / "conformance" / "settings_system_cases.json"


def command(text: str, key: str) -> str:
    """The command the configuration has for ``key`` in the screen's part."""
    found = [line for line in re.findall(rf"{key} = (.+)", text) if "dpms" in line]
    assert len(found) == 1, text
    return str(found[0])


def powered(nest: Nest) -> list[bool]:
    return [m["dpmsStatus"] for m in json.loads(nest.hyprctl("monitors", "-j"))]


def run(nest: Nest, shell_command: str) -> None:
    """The command as hypridle runs it; ``hyprctl`` is the system's (the tests shadow the user's tools on PATH)."""
    assert HYPRCTL is not None, "hyprctl is not installed"
    env = nest.env | {"PATH": f"{Path(HYPRCTL).parent}:{nest.env['PATH']}"}
    subprocess.run(["/bin/sh", "-c", shell_command], env=env, check=True, capture_output=True, timeout=10)  # noqa: S603


def test_the_screen_goes_off_and_on_and_stays_so_when_told_again(tmp_path: Path) -> None:
    cases = json.loads(SYSTEM_CASES.read_text(encoding="utf-8"))["idle"]["render"]
    text = str(next(case["text"] for case in cases if case["settings"]["screen_off_minutes"] > 0))
    off, on = command(text, "on-timeout"), command(text, "on-resume")
    after_sleep = command(text, "after_sleep_cmd")
    with nested_hyprland(tmp_path) as nest:
        assert powered(nest) == [True]
        for told, want, why in (
            (after_sleep, [True], "awake again with the screen on: it stays on"),
            (off, [False], "idle: off"),
            (off, [False], "idle again: still off"),
            (on, [True], "in use again: on"),
            (on, [True], "told again: still on"),
            (off, [False], "idle: off"),
            (after_sleep, [True], "awake again with the screen off: on"),
        ):
            run(nest, told)
            assert wait_for(lambda want=want: powered(nest) == want), f"{why}: {powered(nest)}"  # type: ignore[misc]
