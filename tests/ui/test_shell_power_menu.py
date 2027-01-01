# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native power menu, driven from outside: fuzzel's pixels, and the script's behaviour against a mocked logind.

The desktop process (neodesk-shell) runs in the headless compositor; the power key is ``neodesk power-menu``, keys
come from the session's virtual keyboard, the pointer from its virtual pointer. The goldens are fuzzel 1.15's own
screenshots (tests/ui/fuzzel_reference.py): the menu must be the same pixels in the same place, at 1x and 2x. The
choices reach a dbusmock logind on a private system bus. This compositor doesn't say which windows are open, so nothing
has to close first; tests/integration/test_session_end.py covers that, and Log out.
"""

import subprocess
from pathlib import Path

import gi
import pytest

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf  # noqa: E402 - must follow gi.require_version

from tests.images import load_png  # noqa: E402 - after gi.require_version, as the imports above
from tests.mocked_logind import logind, logind_calls  # noqa: E402
from tests.ui.power_menu_states import GOLDEN, STATES  # noqa: E402
from tests.ui.shell_driver import Shell, extents, running, wait_for  # noqa: E402
from tests.ui.test_shell_dock import QUIET, config  # noqa: E402

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

BLACK = '[wallpaper]\nmode = "colour"\ncolour = "#000000"\n'  # fuzzel was photographed over the compositor's black
ROSE_GOLD = '[appearance]\ntheme = "rose-gold"\n'  # fuzzel's reference shots use the Rose Gold palette
TITLE = "Power"
SCREEN = (1280, 800)
SIZE_1X = (282, 174)  # fuzzel's window at 1x
ROW_TOP, ROW_HEIGHT = 32, 22  # the entry rows at 1x: 2 + 8 + 22 px down, 22 px tall
RGB = 3


def lit_box(image: GdkPixbuf.Pixbuf) -> tuple[int, int, int, int]:
    """The box (x, y, width, height) of the pixels that are not black: fuzzel's window in its screenshot."""
    pixels, stride, channels = image.get_pixels(), image.get_rowstride(), image.get_n_channels()
    xs, ys = [], []
    for y in range(image.get_height()):
        row = pixels[y * stride : y * stride + image.get_width() * channels]
        lit = [x for x in range(image.get_width()) if any(row[x * channels : x * channels + RGB])]
        if lit:
            xs += [lit[0], lit[-1]]
            ys.append(y)
    return min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1


def region(image: GdkPixbuf.Pixbuf, box: tuple[int, int, int, int]) -> list[bytes]:
    """The RGB rows of ``box`` in ``image``."""
    x, y, width, height = box
    pixels, stride, channels = image.get_pixels(), image.get_rowstride(), image.get_n_channels()
    rows = []
    for row in range(y, y + height):
        line = pixels[row * stride + x * channels : row * stride + (x + width) * channels]
        rows.append(bytes(b for i, b in enumerate(line) if i % channels < RGB))
    return rows


def differing(seen: list[bytes], expected: list[bytes]) -> int:
    """Pixels whose colour differs at all."""
    return sum(
        a[i : i + RGB] != b[i : i + RGB] for a, b in zip(seen, expected, strict=True) for i in range(0, len(a), RGB)
    )


def sway(shell: Shell, command: str) -> None:
    sock = next(shell.session.runtime_dir.glob("sway-ipc.*.sock"))
    env = {k: v for k, v in shell.env.items() if k != "LD_PRELOAD"}
    subprocess.run(["/usr/bin/swaymsg", "-s", str(sock), command], env=env, check=True, capture_output=True)  # noqa: S603


def open_menu(shell: Shell) -> None:
    done = shell.neodesk("power-menu")
    assert done.returncode == 0, done.stderr
    assert wait_for(lambda: menu_size(shell) is not None), "the power menu opens"


def menu_size(shell: Shell) -> tuple[int, int] | None:
    """The menu window's size (None when it is not showing)."""
    found = shell.showing(TITLE, "frame") or shell.showing(TITLE, "window")
    return extents(found[0])[2:] if found else None


def screenshot(shell: Shell, path: Path) -> GdkPixbuf.Pixbuf:
    env = {k: v for k, v in shell.env.items() if k != "LD_PRELOAD"}
    subprocess.run(["/usr/bin/grim", str(path)], env=env, check=True)  # noqa: S603
    image = load_png(path)
    assert image is not None
    return image


def test_the_power_menu_is_fuzzels_menu_pixel_for_pixel(tmp_path: Path) -> None:
    """Every state against fuzzel's own screenshot of it: the menu's pixels, in the same place, identical."""
    shots = tmp_path / "shots"
    shots.mkdir()
    report = {}
    with running(tmp_path, config(QUIET, BLACK, ROSE_GOLD)) as shell:
        for name, scale, typed, keys in STATES:
            sway(shell, f"output * scale {scale}")
            golden = load_png(GOLDEN / f"{name}.png")
            assert golden is not None
            box = lit_box(golden)
            expected = region(golden, box)
            open_menu(shell)
            if typed:
                shell.type(typed)
            for key in keys:
                if len(key) == 1:
                    shell.type(key)
                else:
                    shell.key(key)

            def drawn(name: str = name, box: tuple[int, int, int, int] = box, expected: list[bytes] = expected) -> bool:
                return region(screenshot(shell, shots / f"{name}.png"), box) == expected

            wait_for(drawn)  # the last key's frame, once drawn
            report[name] = differing(region(screenshot(shell, shots / f"{name}.png"), box), expected)
            shell.neodesk("power-menu")  # the power key again: closed
            assert wait_for(lambda: menu_size(shell) is None), "the power key closes it"
    assert report == {name: 0 for name, *_ in STATES}, f"pictures in {shots}"


def test_the_choices_reach_logind(tmp_path: Path) -> None:
    def action_calls(address: str) -> list[tuple[str, list[object]]]:
        return [c for c in logind_calls(address) if c[0] not in ("Inhibit", "ListInhibitors")]

    with (
        logind() as address,
        running(tmp_path, config(QUIET, BLACK), extra_env={"DBUS_SYSTEM_BUS_ADDRESS": address}) as shell,
    ):
        open_menu(shell)
        assert menu_size(shell) == SIZE_1X, "at fuzzel's size"
        shell.type("sh")
        shell.key("Return")
        assert wait_for(lambda: menu_size(shell) is None), "Enter closes it"
        assert wait_for(lambda: action_calls(address) == [("PowerOff", [True])]), "Shut down powers off"

        open_menu(shell)
        shell.key("Down", "Return")
        assert wait_for(lambda: len(action_calls(address)) == 2)
        assert action_calls(address)[-1] == ("Suspend", [True]), "Down and Enter suspend"

        open_menu(shell)
        shell.key("Return")
        assert wait_for(lambda: len(action_calls(address)) == 3)
        assert action_calls(address)[-1] == ("LockSession", ["auto"]), "Enter on Lock locks the session"

        open_menu(shell)
        shell.key("Down", "Down", "Return")
        assert wait_for(lambda: len(action_calls(address)) == 4)
        assert action_calls(address)[-1] == ("Reboot", [True]), "Restart reboots"

        open_menu(shell)
        shell.key("Escape")
        assert wait_for(lambda: menu_size(shell) is None), "Esc closes it"
        open_menu(shell)
        assert shell.neodesk("power-menu").returncode == 0
        assert wait_for(lambda: menu_size(shell) is None), "a second press of the power key closes it"

        open_menu(shell)
        shell.key("Down", "Down", "Down", "Down", "Down", "Return")
        assert wait_for(lambda: menu_size(shell) is None), "Cancel closes it"

        open_menu(shell)
        left, top = (SCREEN[0] - SIZE_1X[0]) // 2, (SCREEN[1] - SIZE_1X[1]) // 2
        shell.pointer(left + 150, top + 60)  # fuzzel follows the pointer only once it has really moved
        shell.click(left + 150, top + ROW_TOP + ROW_HEIGHT + 8)  # onto the second row (Sleep), and click
        assert wait_for(lambda: menu_size(shell) is None), "a click chooses the row under the pointer"
        assert wait_for(lambda: len(action_calls(address)) == 5)
        assert action_calls(address)[-1] == ("Suspend", [True]), "and the choice runs"

        open_menu(shell)
        shell.click(left + 150, top + 60, "right")
        assert wait_for(lambda: menu_size(shell) is None), "a right click cancels"
        assert len(action_calls(address)) == 5, "nothing else reached logind"
