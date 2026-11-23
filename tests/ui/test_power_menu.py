"""The power menu: fuzzel's look, pixel for pixel, and the script's behaviour against a mocked logind."""

import os
import subprocess
from collections.abc import Iterator
from pathlib import Path

import gi
import pytest
from dbusmock import DBusTestCase

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf  # noqa: E402 - must follow gi.require_version

from neodesk import paths  # noqa: E402
from tests.images import load_png  # noqa: E402 - after gi.require_version, as the imports above
from tests.ui.power_menu_states import GOLDEN, STATES  # noqa: E402
from tests.ui.test_dock import run  # noqa: E402

pytestmark = pytest.mark.ui

ROOT = Path(__file__).resolve().parents[2]
RGB = 3


def test_the_power_menu_is_fuzzels_menu_pixel_for_pixel(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """Every state against fuzzel's own screenshot of it (tests/ui/fuzzel_reference.py): the whole output, identical.

    The goldens are fuzzel 1.15 run with ~/.local/bin/power-menu's flags in the same headless Sway; NeoDesk must
    draw the same pixels in the same place at 1x and 2x.
    """
    shots = tmp_path / "shots"
    shots.mkdir()
    env = {"HOME": str(xdg_env.home), "NEODESK_TEST_SHOTS": str(shots), "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}"}
    assert run("power_menu_look.py", tmp_path, env) == []
    differing = {}
    for name, *_ in STATES:
        seen = load_png(shots / f"{name}.png")
        fuzzel = load_png(GOLDEN / f"{name}.png")
        assert seen is not None
        assert fuzzel is not None
        differing[name] = _differing(seen, fuzzel)
    assert differing == {name: 0 for name, *_ in STATES}


def _rgb_rows(image: GdkPixbuf.Pixbuf) -> list[bytes]:
    pixels, stride, channels = image.get_pixels(), image.get_rowstride(), image.get_n_channels()
    rows = []
    for y in range(image.get_height()):
        row = pixels[y * stride : y * stride + image.get_width() * channels]
        rows.append(row if channels == RGB else bytes(b for i, b in enumerate(row) if i % channels < RGB))
    return rows


def _differing(a: GdkPixbuf.Pixbuf, b: GdkPixbuf.Pixbuf) -> int:
    """Pixels whose colour differs at all (the sizes must match)."""
    assert (a.get_width(), a.get_height()) == (b.get_width(), b.get_height())
    count = 0
    for row_a, row_b in zip(_rgb_rows(a), _rgb_rows(b), strict=True):
        if row_a != row_b:
            count += sum(row_a[x : x + RGB] != row_b[x : x + RGB] for x in range(0, len(row_a), RGB))
    return count


@pytest.fixture
def logind_bus(monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    """A private system bus with dbusmock's logind."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    server = DBusTestCase.spawn_server_template("logind", {}, stdout=subprocess.DEVNULL)[0]
    try:
        yield address
    finally:
        server.terminate()
        server.wait()
        DBusTestCase.tearDownClass()


def test_power_menu_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path, logind_bus: str) -> None:
    env = {"HOME": str(xdg_env.home), "DBUS_SYSTEM_BUS_ADDRESS": logind_bus, "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}"}
    assert run("power_menu_behaviour.py", tmp_path, env) == [
        "it opens: True",
        "at fuzzel's size: True",
        "typing filters the entries: True",
        "Enter closes it: True",
        "Enter on Shut down powers off through logind: True",
        "Down and Enter suspend: True",
        "Enter on Lock locks the current session: True",
        "Restart reboots: True",
        "Log out ends the session through the compositor: True",
        "Esc closes it: True",
        "the power key opens it again: True",
        "and a second press closes it: True",
        "Cancel closes it: True",
        "the pointer selects the row under it: True",
        "a click chooses it: True",
        "and the choice runs: True",
        "a right click cancels: True",
        "nothing else reached logind: True",
    ]
