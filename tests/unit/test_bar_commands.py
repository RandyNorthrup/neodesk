"""Bar items run the owner's Waybar on-click commands the way Waybar ran them, and say where the item is."""

import time
from pathlib import Path

import pytest

from neodesk import config
from neodesk.bar import window

WAIT_S = 3.0


def wait_for(path: Path) -> str:
    deadline = time.monotonic() + WAIT_S
    while time.monotonic() < deadline:
        if path.is_file() and path.read_text(encoding="utf-8").endswith("\n"):
            return path.read_text(encoding="utf-8")
        time.sleep(0.02)
    raise TimeoutError(path)


@pytest.mark.usefixtures("fake_systemd_run")
def test_a_command_runs_through_the_shell_with_the_item_place(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("LD_PRELOAD", "/usr/lib/libgtk4-layer-shell.so")
    out = tmp_path / "out"
    window.run_command(f'echo "$DROPDOWN_ANCHOR|${{LD_PRELOAD:-none}}" > {out}', "1700,120,2560")
    assert wait_for(out) == "1700,120,2560|none\n"  # NeoDesk's own preload does not reach the flyout


def test_commands_come_from_the_bar_settings() -> None:
    settings = config.BarConfig(
        clock_click="~/.local/bin/clock-menu",
        bluetooth_click="~/.local/bin/bt-menu",
        bluetooth_right_click="blueman-manager",
        network_click="~/.local/bin/wifi-menu",
        network_right_click="nm-connection-editor",
        volume_click="~/.local/bin/audio-menu",
        battery_click="~/.local/bin/battery-menu",
    )
    commands = window.Commands.of(settings)
    assert commands.left == {
        "clock": "~/.local/bin/clock-menu",
        "bluetooth": "~/.local/bin/bt-menu",
        "network": "~/.local/bin/wifi-menu",
        "volume": "~/.local/bin/audio-menu",
        "battery": "~/.local/bin/battery-menu",
    }
    assert commands.right == {"bluetooth": "blueman-manager", "network": "nm-connection-editor"}
