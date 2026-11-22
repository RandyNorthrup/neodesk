"""The key OSD in a real compositor: what the keys change and show, and how the cards look.

The services are mocks on private buses (logind writing a scratch light tree, an MPRIS player) and a private
PipeWire: no key reaches this computer's lights, sound or players.
"""

import os
import shutil
import subprocess
import sys
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

import gi
import pytest
from dbusmock import DBusTestCase

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf  # noqa: E402 - must follow gi.require_version

from neodesk import paths  # noqa: E402
from tests.ui import osd_look, osd_services  # noqa: E402
from tests.ui.harness import headless_sway  # noqa: E402
from tests.ui.test_bar import _differing  # noqa: E402
from tests.ui.test_dock import run  # noqa: E402

pytestmark = pytest.mark.ui

ROOT = Path(__file__).resolve().parents[2]
GOLDEN = ROOT / "tests" / "golden" / "osd"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
HOST_START_S = 15.0
COMMAND_TIMEOUT_S = 30


@contextmanager
def services(*, player: bool) -> Iterator[dict[str, str]]:
    """Logind (writing a scratch light tree: screen 40 of 80, keyboard 256 of 512) and, if asked, a playing player."""
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    lights = osd_services.light_tree(osd_look.light_root(), 40, 256)
    servers = [osd_services.start_logind(lights)] + ([osd_services.start_player()] if player else [])
    try:
        yield {
            "DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
            "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
            "NEODESK_TEST_LIGHTS": str(lights),
            "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}",
        }
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()
        shutil.rmtree(lights, ignore_errors=True)


@pytest.fixture
def mocked_osd(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """The mocked services with a playing MPRIS player."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    with services(player=True) as env:
        yield env


@pytest.fixture
def mocked_lights(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """The mocked services without a player (the look test starts and stops its own)."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    with services(player=False) as env:
        yield env


def test_the_keys_change_and_show(xdg_env: paths.XdgDirs, tmp_path: Path, mocked_osd: dict[str, str]) -> None:
    env = {"HOME": str(xdg_env.home)} | mocked_osd | osd_look.RENDERER
    assert run("osd_behaviour.py", tmp_path, env) == [
        "the card starts hidden: True",
        "volume up makes the change through WirePlumber: True",
        "the card shows the new volume and the output: True",
        "it is drawn 12 px from the top and right edges, 320 px wide: True",
        "repeated presses update the card: True",
        "and each one changes the volume: True",
        "mute mutes the output and dims the card: True",
        "a second press unmutes it: True",
        "brightness up asks logind for the next step and shows it: True",
        "the screen stops at its floor, never dark: True",
        "the keyboard backlight goes off, dimmed: True",
        "play/pause pauses the player and shows it: True",
        "next shows the new track with the skip arrow: True",
        "the card goes 1.6 s after the last press: True",
        "without the host the command still succeeds: True",
        "and plays the player again: True",
        "and lowers the volume itself: True",
        "without a card: True",
    ]


def test_the_cards_look_as_reviewed(xdg_env: paths.XdgDirs, tmp_path: Path, mocked_lights: dict[str, str]) -> None:
    """Every card at 2x against the reviewed pictures.

    The goldens were checked against desktop-osd (the prototype, driven the same way in the same harness, both drawn
    by GTK's cairo renderer) on 2026-11-20: identical, pixel for pixel, in all twelve states. Regenerate after an
    intended change with NEODESK_UPDATE_GOLDEN=1, and review them.
    """
    lights = Path(mocked_lights["NEODESK_TEST_LIGHTS"])
    with headless_sway(tmp_path) as session:
        osd_look.scale_2x(session)
        with osd_look.pipewire(session.runtime_dir) as sound:
            env = session.env | sound | mocked_lights | osd_look.RENDERER | {"HOME": str(xdg_env.home)}
            log = (tmp_path / "host.log").open("w")
            host = subprocess.Popen(  # noqa: S603 - our interpreter and our own script
                [sys.executable, str(ROOT / "tests" / "ui" / "osd_host.py")], env=env, stdout=log, stderr=log
            )
            try:
                socket = session.runtime_dir / "neodesk-warm.sock"
                deadline = time.monotonic() + HOST_START_S
                while not socket.exists():
                    assert host.poll() is None, (tmp_path / "host.log").read_text()
                    assert time.monotonic() < deadline, "the host did not start"
                    time.sleep(osd_look.POLL_S)

                def send(action: str) -> None:
                    done = subprocess.run(  # noqa: S603 - our interpreter and our own command
                        [sys.executable, "-m", "neodesk", "osd", action],
                        env=env,
                        capture_output=True,
                        text=True,
                        timeout=COMMAND_TIMEOUT_S,
                        check=False,
                    )
                    assert done.returncode == 0, done.stderr

                shots = osd_look.capture(session, sound, lights, send, tmp_path / "cards")
            finally:
                host.terminate()
                host.wait(timeout=HOST_START_S)
                log.close()
    differing = {}
    for shot in shots:
        golden = GOLDEN / shot.name
        if UPDATE:
            GOLDEN.mkdir(parents=True, exist_ok=True)
            golden.write_bytes(shot.read_bytes())
        seen, reviewed = GdkPixbuf.Pixbuf.new_from_file(str(shot)), GdkPixbuf.Pixbuf.new_from_file(str(golden))
        assert seen is not None
        assert reviewed is not None
        assert (seen.get_width(), seen.get_height()) == (reviewed.get_width(), reviewed.get_height())
        differing[shot.stem] = _differing(seen, reviewed)
    changed = {name: count for name, count in differing.items() if count}
    assert sorted(differing) == sorted(step.name for step in osd_look.STEPS)
    assert not changed, f"cards that differ from the reviewed pictures (pixels): {changed}"
