# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""M0 certification: a GTK layer-shell surface renders inside the headless compositor (screenshot pixels)."""

import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest
from gi.repository import GLib

from tests.ui.bar_drive import answering
from tests.ui.harness import headless_sway

pytestmark = pytest.mark.ui

HELPER = Path(__file__).with_name("show_layer.py")
MAP_TIMEOUT_S = 10.0
SETTLE_S = 0.3
ANSWER_S = 2.0  # how long the bar waits for an app's answer
RED = (255, 0, 0)


def _pixel(ppm: bytes, x: int, y: int) -> tuple[int, int, int]:
    header_end = 0
    fields: list[bytes] = []
    while len(fields) < 4:  # P6, width, height, maxval
        token_start = header_end
        while ppm[token_start : token_start + 1].isspace():
            token_start += 1
        header_end = token_start
        while not ppm[header_end : header_end + 1].isspace():
            header_end += 1
        fields.append(ppm[token_start:header_end])
    width = int(fields[1])
    data = ppm[header_end + 1 :]
    offset = (y * width + x) * 3
    return data[offset], data[offset + 1], data[offset + 2]


def test_fake_apps_answer_while_the_test_is_busy() -> None:
    """The bar waits 2 s for an app: a test that looks at the screen for longer must not keep its fake app silent."""
    answered = threading.Event()
    with answering():
        GLib.idle_add(answered.set)  # a call for the fake app, handled by GLib's main context like D-Bus calls
        assert answered.wait(ANSWER_S), "a fake app does not answer while the test is busy"


def test_layer_surface_is_rendered(tmp_path: Path) -> None:
    grim = shutil.which("grim")
    assert grim, "grim is needed to read back the compositor's output"
    with headless_sway(tmp_path) as session:
        before = subprocess.run([grim, "-t", "ppm", "-"], env=session.env, capture_output=True, check=True).stdout  # noqa: S603
        # Our own interpreter running our own helper file: no untrusted input reaches the command line.
        proc = subprocess.Popen(  # noqa: S603
            [sys.executable, str(HELPER)],
            env=session.env,
            stdout=subprocess.PIPE,
            text=True,
        )
        try:
            assert proc.stdout is not None
            deadline = time.monotonic() + MAP_TIMEOUT_S
            line = proc.stdout.readline().strip()
            assert line == "mapped", f"helper said {line!r}"
            assert time.monotonic() < deadline
            time.sleep(SETTLE_S)
            after = subprocess.run([grim, "-t", "ppm", "-"], env=session.env, capture_output=True, check=True).stdout  # noqa: S603
        finally:
            proc.terminate()
            proc.wait(timeout=MAP_TIMEOUT_S)
    # Anchored to all four edges, the surface must cover the whole output, corners included.
    points = [(640, 400), (2, 2), (1277, 2), (2, 797), (1277, 797)]
    assert all(_pixel(before, x, y) != RED for x, y in points), "the empty desktop must not already be red"
    assert [_pixel(after, x, y) for x, y in points] == [RED] * len(points)
