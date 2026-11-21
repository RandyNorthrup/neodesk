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


@pytest.mark.parametrize("text", ["not json", "[{}]", '[{"name": "x", "width": "wide"}]', "[1]", "[[]]"])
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


CLIENTS = """[
 {"address": "0x55a1", "mapped": true, "workspace": {"id": 2, "name": "2"}, "class": "kitty",
  "initialClass": "kitty", "title": "shell", "focusHistoryID": 1, "stableId": "1a2b"},
 {"address": "0x55a2", "mapped": true, "workspace": {"name": "special:gba"}, "class": "",
  "initialClass": "mgba", "title": "Game", "focusHistoryID": 2, "stableId": "3c4d"},
 {"address": "0x55a3", "mapped": false, "workspace": {"id": 1, "name": "1"}, "class": "hidden",
  "title": "unmapped", "focusHistoryID": 3},
 {"address": "0x55a4", "mapped": true, "workspace": {"id": -1, "name": ""}, "class": "popup",
  "title": "unmanaged", "focusHistoryID": 4},
 {"address": "0x55a5", "mapped": true, "workspace": {"id": 1, "name": "1"}, "class": "firefox",
  "initialClass": "firefox", "title": "Web", "focusHistoryID": 0, "stableId": "5e6f"},
 {"address": "0x55a6", "mapped": true, "workspace": {"id": 3, "name": "3"}, "class": "new", "title": "No history"}
]"""


def test_windows_are_the_mapped_ones_on_a_workspace_most_recent_first() -> None:
    fake = Fake(CLIENTS)
    windows = hyprland.Hyprland(fake).windows()
    assert fake.calls == [["-j", "clients"]]
    assert [w.title for w in windows] == ["Web", "shell", "Game", "No history"]
    assert windows[2] == base.Window("0x55a2", "3c4d", "", "mgba", "Game", "special:gba")
    assert windows[3].stable_id == ""  # not reported: nothing to capture


@pytest.mark.parametrize(
    "text", ["not json", '[{"mapped": true}]', '[{"address": "0x1", "mapped": true, "workspace": 3}]']
)
def test_unexpected_window_data_is_a_compositor_error(text: str) -> None:
    with pytest.raises(base.CompositorError, match="unexpected window data"):
        hyprland.Hyprland(Fake(text)).windows()


def test_focusing_a_window_dispatches_to_its_address() -> None:
    ok = Fake("ok")
    hyprland.Hyprland(ok).focus_window(base.Window("0x55a1", "", "kitty", "", "", "2"))
    assert ok.calls == [["dispatch", 'hl.dsp.focus({ window = "address:0x55a1" })']]
    with pytest.raises(base.CompositorError, match="did not focus"):
        hyprland.Hyprland(Fake("warning: hl.focus: window not found")).focus_window(
            base.Window("0x55a1", "", "", "", "", "")
        )


@pytest.mark.parametrize("address", ["", "55a1", '0x1" }) hl.dsp.exec_cmd("x', "0xzz"])
def test_anything_but_a_window_address_never_reaches_hyprctl(address: str) -> None:
    fake = Fake("ok")
    with pytest.raises(base.CompositorError, match="not a Hyprland window address"):
        hyprland.Hyprland(fake).focus_window(base.Window(address, "", "", "", "", ""))
    assert fake.calls == []
