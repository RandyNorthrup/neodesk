"""Hyprland backend: parses real hyprctl output and reports failures as CompositorError."""

from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk.compositor import base, hyprland

if TYPE_CHECKING:
    from collections.abc import Sequence

FIXTURE = (Path(__file__).parents[1] / "fixtures" / "hyprland" / "monitors-laptop.json").read_text()


def test_parses_a_recorded_laptop_monitor() -> None:
    (laptop,) = hyprland.parse_monitors(FIXTURE)
    assert laptop.name == "eDP-1"
    assert laptop.mode == base.Mode(2560, 1600, 60.001)
    assert laptop.scale == 2
    assert laptop.logical_size == (1280, 800)
    assert laptop.focused
    assert laptop.enabled
    assert laptop.mirror_of is None
    assert laptop.mode.refresh_hz == pytest.approx(60.001)
    assert laptop.vrr is False
    assert base.Mode(2560, 1600, 60.0) in laptop.available_modes


def test_rotated_outputs_swap_logical_width_and_height() -> None:
    (laptop,) = hyprland.parse_monitors(FIXTURE.replace('"transform": 0', '"transform": 1'))
    assert laptop.logical_size == (800, 1280)


@pytest.mark.parametrize("text", ["not json", "[{}]", '[{"name": "x", "width": "wide"}]'])
def test_unexpected_data_is_a_compositor_error(text: str) -> None:
    with pytest.raises(base.CompositorError):
        hyprland.parse_monitors(text)


def test_parse_mode() -> None:
    assert hyprland.parse_mode("1920x1080@144.00Hz") == base.Mode(1920, 1080, 144.0)
    with pytest.raises(base.CompositorError):
        hyprland.parse_mode("1920x1080")


class Fake:
    def __init__(self, out: str) -> None:
        self.out = out
        self.calls: list[list[str]] = []

    def __call__(self, args: Sequence[str]) -> str:
        self.calls.append(list(args))
        return self.out


def test_focused_monitor_and_eval() -> None:
    backend = hyprland.Hyprland(Fake(FIXTURE))
    assert backend.focused_monitor().name == "eDP-1"
    ok = Fake("ok")
    hyprland.Hyprland(ok).eval_lua("x = 1")
    assert ok.calls == [["eval", "x = 1"]]
    with pytest.raises(base.CompositorError, match="rejected"):
        hyprland.Hyprland(Fake("syntax error near x")).eval_lua("x =")


def test_no_enabled_monitor_is_an_error() -> None:
    backend = hyprland.Hyprland(Fake(FIXTURE.replace('"disabled": false', '"disabled": true')))
    with pytest.raises(base.CompositorError, match="no enabled output"):
        backend.focused_monitor()


def test_outside_hyprland_fails_at_once(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv(hyprland.INSTANCE_VARIABLE, raising=False)
    with pytest.raises(base.CompositorError, match="not running under Hyprland"):
        hyprland.run_hyprctl(["version"])


def test_hyprctl_failures_become_compositor_errors(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv(hyprland.INSTANCE_VARIABLE, "test")
    monkeypatch.setattr(hyprland, "HYPRCTL", "/nonexistent/hyprctl")
    with pytest.raises(base.CompositorError, match="hyprctl failed"):
        hyprland.run_hyprctl(["version"])
    monkeypatch.setattr(hyprland, "HYPRCTL", "false")
    with pytest.raises(base.CompositorError, match="failed"):
        hyprland.run_hyprctl(["version"])
