# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The states in which the dock's orb cannot be seen, on the nested Hyprland, and what the process says of the orb.

For its test (``test_shell_orb_unseen.py``) and its measurement (``orb_unseen_measure.py``), with the desktop process
started by ``running(hyprland=…)``.

The screen goes off through Hyprland's ``dpms`` dispatcher, the session is locked by ``hyprlock`` (unlocked again with
SIGUSR1, as hyprlock offers) and a window is made fullscreen by a test client (``pictured_windows.py``).
"""

import contextlib
import json
import signal
import subprocess
import sys
from collections.abc import Iterator, Mapping
from pathlib import Path

from tests.ui.shell_driver import Shell, wait_for

ROOT = Path(__file__).resolve().parents[2]
HYPRLOCK = "/usr/bin/hyprlock"
LOCK_CONFIG = "general {\n    immediate_render = true\n}\nbackground {\n    color = rgba(0, 0, 0, 1.0)\n}\n"
FULLSCREEN_CLASS = "org.neodesk.TestFullscreen"
SOLID = (32, 64, 224)  # the fullscreen window's colour
HYPRLAND_FULLSCREEN = 2  # a client's "fullscreen" when it covers the output (1 is maximised)
ANSWER_S = 10.0
DOCK = "neodesk-dock"


def orb(shell: Shell) -> Mapping[str, object]:
    """What the desktop process says of the orb (``stats``): whether it can be seen, and its frames so far."""
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    found = stats["orb"]
    assert isinstance(found, dict)
    return found


def frames(shell: Shell) -> int:
    """The frames the orb has drawn so far."""
    return int(str(orb(shell)["frames"]))


def powered(shell: Shell) -> dict[str, bool]:
    """Each output's power as Hyprland reports it."""
    return {m["name"]: m["dpmsStatus"] for m in json.loads(shell.hyprctl("monitors", "-j"))}


def dpms(shell: Shell, action: str, monitor: str | None = None) -> None:
    """Hyprland's dpms dispatcher (``disable``: the screen off; every output, or ``monitor``), as it then reports.

    ``hl.dsp.dpms("off")`` and ``("on")`` both toggle on Hyprland 0.57: only the ``action`` table says which.
    """
    target = f', monitor = "{monitor}"' if monitor else ""
    before = powered(shell)
    assert shell.hyprctl("dispatch", f'hl.dsp.dpms({{ action = "{action}"{target} }})').strip() == "ok"
    want = {name: (action == "enable" if monitor in {None, name} else on) for name, on in before.items()}
    assert wait_for(lambda: powered(shell) == want), (powered(shell), want)


@contextlib.contextmanager
def locked(shell: Shell, work: Path) -> Iterator[None]:
    """The session locked by hyprlock while inside; unlocked after."""
    config = work / "hyprlock.conf"
    config.write_text(LOCK_CONFIG, encoding="utf-8")
    lock = subprocess.Popen(  # noqa: S603 - the system's hyprlock, on the test's own Hyprland
        [HYPRLOCK, "--config", str(config), "--no-fade-in"],
        env=shell.env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        yield
    finally:
        lock.send_signal(signal.SIGUSR1)  # hyprlock's own way to unlock
        lock.wait(timeout=ANSWER_S)


@contextlib.contextmanager
def fullscreen(shell: Shell) -> Iterator[None]:
    """A window fullscreen on the focused output (``SOLID`` all over) while inside; gone after."""
    window = subprocess.Popen(  # noqa: S603 - our interpreter and our own test client
        [sys.executable, "-m", "tests.ui.pictured_windows", "fullscreen", FULLSCREEN_CLASS, *map(str, SOLID)],
        env=shell.env | {"PYTHONPATH": f"{ROOT}:{ROOT / 'src'}"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert window.stdout is not None
        assert window.stdout.readline().strip() == "ready"
        assert wait_for(lambda: any(c["class"] == FULLSCREEN_CLASS and c["fullscreen"] == HYPRLAND_FULLSCREEN
                                    for c in json.loads(shell.hyprctl("clients", "-j"))))  # fmt: skip
        yield
    finally:
        assert window.stdin is not None
        window.stdin.close()
        window.wait(timeout=ANSWER_S)


def layers(shell: Shell) -> list[tuple[str, str, int, int, int, int]]:
    """Every mapped layer surface: its output, namespace and box (logical pixels)."""
    found = []
    for output, shown in json.loads(shell.hyprctl("layers", "-j")).items():
        for level in shown["levels"].values():
            found += [(output, s["namespace"], s["x"], s["y"], s["w"], s["h"]) for s in level]
    return found


def docked_on(shell: Shell) -> list[str]:
    """The outputs the dock's surface is on."""
    return [output for output, namespace, *_ in layers(shell) if namespace == DOCK]
