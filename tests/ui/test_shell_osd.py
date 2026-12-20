# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native key OSD, driven from outside: the keys' changes, the card on screen, and its pictures.

The desktop process (neodesk-shell) runs in the headless compositor with mocked services on private buses (logind
writing a scratch light tree, an MPRIS player) and a private PipeWire; every key is ``neodesk osd <action>``, the native
command a key binding runs. What the card shows is read from its accessibility tree and the screen; what a key changed
is read from the services themselves (wpctl against the test's PipeWire, the light files, the mocks' call logs).

The pictures are compared with the Python reference's (tests/golden/osd, identical to desktop-osd's).
"""

import os
import shutil
import subprocess
import tempfile
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

import gi
import pytest
from dbusmock import DBusTestCase

gi.require_version("GdkPixbuf", "2.0")

from tests.images import load_png  # noqa: E402 - after gi.require_version, as the imports above
from tests.ui import osd_look, osd_services  # noqa: E402
from tests.ui.harness import SOCKET_ROOT  # noqa: E402
from tests.ui.shell_driver import Screen, Shell, extents, running, wait_for  # noqa: E402
from tests.ui.test_bar import _differing  # noqa: E402

GOLDEN = Path(__file__).parents[1] / "golden" / "osd"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
from tests.ui.test_shell_dock import QUIET, config  # noqa: E402

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

BLACK = '[wallpaper]\nmode = "colour"\ncolour = "#000000"\n'  # reference pictures use pure black
WPCTL = "/usr/bin/wpctl"
SYSTEM_DATA = "/usr/local/share:/usr/share"  # where the icon themes are
SINK = "@DEFAULT_AUDIO_SINK@"
SCREEN_W = 1280
CARD_W, MARGIN, VISIBLE_S = 320, 12, 1.6  # desktop-osd's card: 320 px wide, 12 px in, up 1.6 s after the last press
HIDE_SLACK_S = 1.0  # a loaded machine may hide it late; never early
ICON = (MARGIN + 0, MARGIN, 18 + 28, 80)  # from the card's left edge: its padding and the 28 px icon, top to bottom
CHROMA = 30  # channel spread in the icon: Slate accent (#8a9db6) is 44, dimmed grey is ~18
BAR = "progress bar"


@contextmanager
def mocked(*, player: bool) -> Iterator[dict[str, str]]:
    """Logind writing a scratch light tree (screen 40 of 80, keyboard 256 of 512), a PipeWire, and maybe a player."""
    saved = {
        key: os.environ.pop(key) for key in ("DBUS_SYSTEM_BUS_ADDRESS", "DBUS_SESSION_BUS_ADDRESS") if key in os.environ
    }
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    lights = osd_services.light_tree(osd_look.light_root(), 40, 256)
    servers = [osd_services.start_logind(lights)] + ([osd_services.start_player()] if player else [])
    folder = Path(tempfile.mkdtemp(prefix="nd-pw-", dir=SOCKET_ROOT))  # PipeWire's own: sockets need a short path
    try:
        with osd_look.pipewire(folder) as sound:
            yield {
                "DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
                "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
                "NEODESK_TEST_LIGHTS": str(lights),
                "PIPEWIRE_RUNTIME_DIR": sound["PIPEWIRE_RUNTIME_DIR"],
            } | osd_look.RENDERER
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()
        shutil.rmtree(lights, ignore_errors=True)
        shutil.rmtree(folder, ignore_errors=True)
        os.environ.update(saved)


def wpctl(env: dict[str, str], *args: str) -> str:
    """Run wpctl against the test's PipeWire; what it printed."""
    sound = os.environ | {
        "XDG_RUNTIME_DIR": env["PIPEWIRE_RUNTIME_DIR"],
        "PIPEWIRE_RUNTIME_DIR": env["PIPEWIRE_RUNTIME_DIR"],
    }
    done = subprocess.run([WPCTL, *args], env=sound, capture_output=True, text=True, timeout=10, check=True)  # noqa: S603
    return done.stdout.strip()


def volume(env: dict[str, str]) -> str:
    """The default output's volume as wpctl prints it ("Volume: 0.45", "Volume: 0.60 [MUTED]")."""
    return wpctl(env, "get-volume", SINK)


def card(shell: Shell) -> dict[str, object]:
    """What the card shows: its labels in order (title, value, detail) and the bar's fill (None: no bar)."""
    windows: list[list[dict[str, object]]] = []
    for node in shell.tree():
        if node["depth"] == 1:
            windows.append([])
        if windows:
            windows[-1].append(node)
    # the card's window is the one CARD_W wide (the others: the wallpaper, the dock, named after what they are)
    found = [nodes for nodes in windows if extents(nodes[0])[2] == CARD_W and nodes[0]["showing"]]
    if not found:
        return {"visible": False}
    nodes = found[0]
    bars = [n for n in nodes if n["role"] == BAR and n["showing"]]
    return {
        "visible": True,
        "labels": [n["name"] for n in nodes if n["role"] == "label" and n["showing"]],
        "fraction": round(float(bars[0]["value"]), 4) if bars else None,  # type: ignore[arg-type]
    }


def dimmed(screen: Screen) -> bool:
    """Whether the card's icon is greyed (no accent chroma in it)."""
    left = SCREEN_W - MARGIN - CARD_W
    x0, y0, w, h = ICON
    strongest = max(
        max(r, g, b) - min(r, g, b)
        for y in range(y0, y0 + h)
        for x in range(left + x0, left + w)
        for r, g, b in [screen.at(x, y)]
    )
    return strongest < CHROMA


def press(shell: Shell, action: str) -> float:
    """``neodesk osd ACTION`` as a key runs it; returns when it started (it must succeed)."""
    started = time.monotonic()
    done = shell.neodesk("osd", action)
    assert done.returncode == 0, done.stderr
    return started


def corner(shell: Shell) -> tuple[bytes, ...]:
    """The card's corner of the screen, row by row."""
    screen = shell.screen()
    left = SCREEN_W - MARGIN - CARD_W - 4
    return tuple(screen.pixels[(y * screen.width + left) * 3 : (y * screen.width + SCREEN_W) * 3] for y in range(140))


def test_the_keys_change_and_show(tmp_path: Path) -> None:
    with mocked(player=True) as env, running(tmp_path, config(QUIET, BLACK), extra_env=env) as shell:
        wpctl(env, "set-volume", SINK, "0.40")
        empty = corner(shell)
        assert card(shell) == {"visible": False}, "the card starts hidden"

        press(shell, "volume-up")
        assert volume(env) == "Volume: 0.45", "volume up makes the change through WirePlumber"
        assert card(shell) == {"visible": True, "labels": ["Volume", "45%", "Test sink"], "fraction": 0.45}

        shell.neodesk("osd", "show-volume")  # up again for the screenshots
        assert wait_for(lambda: corner(shell) != empty), "the card is drawn"
        shot = shell.screen()
        left, right, middle = SCREEN_W - MARGIN - CARD_W, SCREEN_W - MARGIN - 1, MARGIN + 30
        assert shot.at(left - 2, middle) == (0, 0, 0)
        assert shot.at(left + 1, middle) != (0, 0, 0)
        assert shot.at(right, middle) != (0, 0, 0)
        assert shot.at(right + 2, middle) == (0, 0, 0)
        assert shot.at(SCREEN_W - 160, MARGIN - 2) == (0, 0, 0)
        assert shot.at(SCREEN_W - 160, MARGIN + 1) != (0, 0, 0), "12 px from the top and right edges, 320 px wide"
        assert not dimmed(shot)

        for _ in range(3):
            press(shell, "volume-up")
        assert card(shell)["labels"] == ["Volume", "60%", "Test sink"], "repeated presses update the card"
        assert volume(env) == "Volume: 0.60", "and each one changes the volume"

        press(shell, "mute")
        assert volume(env) == "Volume: 0.60 [MUTED]"
        assert card(shell)["labels"] == ["Volume", "Muted", "Test sink"]
        assert wait_for(lambda: dimmed(shell.screen())), "mute mutes the output and dims the card"
        press(shell, "mute")
        assert volume(env) == "Volume: 0.60"
        assert card(shell)["labels"] == ["Volume", "60%", "Test sink"]
        assert wait_for(lambda: not dimmed(shell.screen())), "a second press unmutes it"

        press(shell, "brightness-up")
        assert osd_services.brightness_calls()[-1] == ("backlight", "acpi_video0", 44)
        assert card(shell) == {"visible": True, "labels": ["Brightness", "55%"], "fraction": 0.55}

        osd_services.light_tree(Path(env["NEODESK_TEST_LIGHTS"]), 5, 51)
        press(shell, "brightness-down")
        press(shell, "brightness-down")
        calls = osd_services.brightness_calls()
        assert calls[-1] == ("backlight", "acpi_video0", 2), "the screen stops at its floor, never dark"
        assert calls.count(("backlight", "acpi_video0", 2)) == 1, "the screen stops at its floor, never dark"
        assert card(shell)["labels"] == ["Brightness", "2%"]

        press(shell, "kbd-down")
        assert osd_services.level(Path(env["NEODESK_TEST_LIGHTS"]), osd_services.KEYBOARD) == 0
        assert card(shell) == {"visible": True, "labels": ["Keyboard backlight", "Off"], "fraction": 0.0}
        assert wait_for(lambda: dimmed(shell.screen())), "the keyboard backlight goes off, dimmed"

        press(shell, "media-play-pause")
        assert osd_services.player_status() == "Paused"
        assert card(shell) == {
            "visible": True,
            "labels": ["First song", "Paused", "Test Artist · Test Player"],
            "fraction": None,
        }, "play/pause pauses the player and shows it"

        started = press(shell, "media-next")
        assert wait_for(lambda: "Second song" in str(card(shell).get("labels"))), "next shows the new track"
        assert wait_for(lambda: corner(shell) == empty)
        after = time.monotonic() - started
        assert VISIBLE_S <= after < VISIBLE_S + HIDE_SLACK_S, f"the card goes 1.6 s after the last press ({after:.2f})"

        shell.process.terminate()  # the desktop process stops: the keys must keep working
        shell.process.wait(timeout=10)
        assert not shell.socket.exists()
        press(shell, "volume-down")
        press(shell, "media-play-pause")
        press(shell, "brightness-up")
        assert volume(env) == "Volume: 0.55", "without the desktop process the command lowers the volume itself"
        assert osd_services.player_status() == "Playing", "and plays the player again"
        assert osd_services.brightness_calls()[-1] == ("backlight", "acpi_video0", 6), "and steps the screen"
        assert set(corner(shell)) == {bytes(len(empty[0]))}, "without a card"


def test_the_cards_match_the_reference(tmp_path: Path) -> None:
    """Every card at 2x, pixel for pixel, against the Python reference's pictures (desktop-osd's)."""
    # the system's icon themes, as the reference had them (the driver's data folder alone has the fixture apps)
    icons = {"XDG_DATA_DIRS": f"{tmp_path / 'data'}{os.pathsep}{SYSTEM_DATA}"}
    with (
        mocked(player=False) as env,
        running(tmp_path, config(QUIET, BLACK), extra_env=env | icons, a11y=False) as shell,
    ):
        osd_look.scale_2x(shell.session)
        assert wait_for(lambda: shell.screen().width == 2560)

        def send(action: str) -> None:
            press(shell, action)

        sound = {"XDG_RUNTIME_DIR": env["PIPEWIRE_RUNTIME_DIR"], "PIPEWIRE_RUNTIME_DIR": env["PIPEWIRE_RUNTIME_DIR"]}
        lights = Path(env["NEODESK_TEST_LIGHTS"])
        shots = osd_look.capture(shell.session, sound, lights, send, tmp_path / "cards")
    differing = {}
    for shot in shots:
        golden = GOLDEN / shot.name
        if UPDATE:
            golden.write_bytes(shot.read_bytes())
            continue
        seen, reviewed = load_png(shot), load_png(golden)
        assert seen is not None
        assert reviewed is not None
        assert (seen.get_width(), seen.get_height()) == (reviewed.get_width(), reviewed.get_height()), shot.name
        differing[shot.stem] = _differing(seen, reviewed)
    changed = {name: count for name, count in differing.items() if count}
    assert not changed, f"cards that differ from the reference (pixels; pictures in {tmp_path / 'cards'}): {changed}"
