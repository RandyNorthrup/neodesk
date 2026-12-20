# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Timings are judged only on an idle machine (tests/idle.py)."""

from pathlib import Path

import pytest

from tests import idle


def loadavg(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, text: str) -> None:
    path = tmp_path / "loadavg"
    path.write_text(text, encoding="ascii")
    monkeypatch.setattr(idle, "LOADAVG", path)


def test_a_busy_machine_fails_the_timing_as_busy(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    loadavg(tmp_path, monkeypatch, "12.21 12.44 10.99 8/799 2219874\n")
    assert idle.busy() == "machine busy (load 12.21 > 1.5)"
    with pytest.raises(pytest.fail.Exception, match=r"machine busy \(load 12\.21 > 1\.5\): the orb's frame rate"):
        idle.require_idle("the orb's frame rate")


@pytest.mark.parametrize("text", ["0.42 0.80 1.20 1/300 1\n", "1.50 2.00 2.00 1/300 1\n"])
def test_an_idle_machine_lets_the_timing_be_judged(text: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    loadavg(tmp_path, monkeypatch, text)
    assert idle.busy() is None
    idle.require_idle("the orb's frame rate")
