# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Settings' looks, captured page by page on the test compositor, in the same scenery for both implementations.

Every page is opened by request (as `neodesk settings PAGE` does) and photographed, then scrolled down a few
notches at a time and photographed again until its end; then its Advanced settings are opened and the page is
photographed from the top to the end in the same way (``<page>-advanced-<n>``). The Python warm
host's pictures are the goldens (tests/golden/settings/*.png, written by ``python -m tests.ui.settings_goldens``)
and the native desktop process must match them (tests/ui/test_settings_goldens.py).

A few values come from this computer and not from the scenery (its model, processor and kernel, the space on its
disks, the screen's brightness, the clock): their places are masked (:data:`MASKS`), blanked in the goldens and
left out of the comparison, so no personal data is kept and the pictures do not change with the time of day.
"""

import sys
import tempfile
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import dbus

from tests import sandbox
from tests.ui import private_system
from tests.ui.settings_scenery import prepare_home, programs, scenery, system_files
from tests.ui.shell_driver import BINARY, SCREEN, Screen, Shell, extents, running, wait_for
from tests.ui.shell_goldens import CONFIG, PARK, load, save

GOLDEN = Path(__file__).parents[1] / "golden" / "settings"
PAGES = (
    ("appearance", "Appearance"),
    ("dock", "Dock"),
    ("bar", "Bar"),
    ("network", "Network"),
    ("bluetooth", "Bluetooth"),
    ("sound", "Sound"),
    ("display", "Display"),
    ("power", "Power"),
    ("lock", "Lock & login"),
    ("notifications", "Notifications"),
    ("keyboard", "Keyboard & touchpad"),
    ("datetime", "Date & time"),
    ("printers", "Printers & scanners"),
    ("users", "Users & accounts"),
    ("accessibility", "Accessibility"),
    ("updates", "System updates"),
    ("installed-apps", "Installed apps"),
    ("default-apps", "Default apps"),
    ("wallpaper", "Wallpaper"),
    ("screenshots", "Screenshots"),
    ("privacy", "Security & privacy"),
    ("about", "About"),
)
NOTCH_S = 0.05  # more than a frame (60 Hz) between two wheel notches
STEP = 5  # wheel notches between two pictures of one page (each moves it by less than its height)
MOST_STEPS = 12  # the longest page is photographed in fewer steps
INDICATOR_S = 1.2  # GTK hides a scrolled window's scrollbar indicator about a second after the last scroll
MOST_WAITS = 10
OVER_PAGE = (737, 400)  # a place over the page, where the wheel scrolls it
COLLAPSED_PX = 30  # an expander's height while closed (its title only)
VALUES = (640, 1140)  # where the rows' values are written (left and right edge: a long value starts further left)
SHEET_LEFT = 120  # the sheet's left edge: (1280 - 1040) / 2
# The places of values that come from this computer rather than the scenery: (x, y, width, height) by scene.
# Controls whose values come from this computer (its backlights, its clock), wherever a page shows them.
FROM_THIS_COMPUTER = {("Brightness", "slider"), ("Keyboard backlight", "slider"), ("Date and time", "text")}
# Only these pages contain controls matching FROM_THIS_COMPUTER; walking the full AT-SPI tree on every other
# scene adds hundreds of D-Bus round-trips on software-rendered CI runners without matching anything.
DYNAMIC_VALUE_PAGES = frozenset({"display", "keyboard", "datetime"})
PADDING_PX = 50
# The overlay scrollbars (content pane and sidebar): GTK shows each for ~1.5 s after a scroll or page switch and
# sometimes leaves it shown while the rest of the frame is already still; where each pane is scrolled to is in the
# rest of the picture.
SCROLLBAR = (1146, 100, 14, 622)
SIDEBAR_SCROLLBAR = (357, 145, 9, 588)
MASKS: dict[str, list[tuple[int, int, int, int]]] = {
    "about": [(VALUES[0], 250, VALUES[1] - VALUES[0], 125), (VALUES[0], 400, VALUES[1] - VALUES[0], 295)],
    # Installed release version string (`NeoDesk vX.Y.Z`) and host root filesystem/Secure Boot/Lockdown
    # status vary across releases and runner kernels. The longest status, for Btrfs, starts left of the others.
    "updates": [(600, 185, 540, 28), (600, 315, 540, 56), (570, 340, 30, 26)],
    "updates-1": [(600, 222, 540, 56), (570, 225, 30, 26)],
    "privacy": [(600, 182, 540, 34), (600, 428, 540, 92)],
    "privacy-1": [(600, 352, 540, 80)],
    "privacy-advanced": [(600, 182, 540, 34), (600, 428, 540, 92)],
    "privacy-advanced-1": [(600, 132, 540, 56)],
}


@dataclass(frozen=True)
class Scene:
    """A named step whose result is photographed."""

    name: str
    act: Callable[[Shell], None]


def _scroll(shell: Shell, steps: int) -> None:
    """Turn the wheel over the page one notch at a time, each in a frame of its own.

    Notches sent together reach GTK in one frame or several depending on the machine's load, and the page then
    moves by a pixel more or less: one at a time, it moves the same way every run.
    """
    shell.pointer(*OVER_PAGE)
    for _ in range(abs(steps)):
        shell.scroll(1 if steps > 0 else -1)
        time.sleep(NOTCH_S)
    shell.pointer(*PARK)


def _open(page: str, title: str) -> Callable[[Shell], None]:
    def act(shell: Shell) -> None:
        shell.request("settings", page=page)
        # The page's heading as well as its row in the sidebar (the native page is shown once it has been read)
        wait_for(lambda: len(shell.showing(title, "label")) > 1)

    return act


def _advanced(title: str) -> Callable[[Shell], None]:
    def act(shell: Shell) -> None:
        name = f"Advanced {title} settings"

        def expanded() -> bool:
            found = shell.showing(name)
            return bool(found) and extents(found[0])[3] > COLLAPSED_PX

        assert wait_for(lambda: bool(shell.showing(name))), f"{name} is there"
        assert shell.act(name), f"{name} opens"
        assert wait_for(expanded), f"{name} opened"

    return act


def scenes() -> list[Scene]:
    """Every page as it opens, then with its Advanced settings open (each followed by :data:`STEP` notch scrolls)."""
    found = []
    for page, title in PAGES:
        found.append(Scene(page, _open(page, title)))
        if page not in {"about", "screenshots", "printers", "users", "accessibility", "maintenance", "updates"}:
            found.append(Scene(f"{page}-advanced", _advanced(title)))
    return found


def still(shell: Shell) -> Screen:
    """The screen once it has stayed the same for :data:`INDICATOR_S`.

    After a scroll GTK shows the scrollbar for a moment, then hides it: the picture is taken without it.
    """
    previous = shell.screen()
    for _ in range(MOST_WAITS):
        time.sleep(INDICATOR_S)
        current = shell.screen()
        if current.pixels == previous.pixels:
            return current
        previous = current
    return previous


def machine_values(shell: Shell, scene_name: str = "") -> list[tuple[int, int, int, int]]:
    """Where the controls showing this computer's own values are (:data:`FROM_THIS_COMPUTER`), with room around them.

    GTK's accessible positions leave out the containers' padding (up to :data:`PADDING_PX` here), so each box is
    grown by that much down and to the right; both implementations report the same positions for the same widgets.
    """
    if scene_name and scene_name.split("-", maxsplit=1)[0] not in DYNAMIC_VALUE_PAGES:
        return []
    boxes = []
    for node in shell.tree():
        if node["showing"] and (node["name"], node["role"]) in FROM_THIS_COMPUTER:
            x, y, w, h = extents(node)
            boxes.append((max(x, 0), max(y, 0), w + PADDING_PX, h + PADDING_PX))
    return boxes


def masked(screen: Screen, scene: str, found: list[tuple[int, int, int, int]] | None = None) -> Screen:
    """``screen`` with the places of :data:`MASKS` and ``found`` blanked (black)."""
    boxes = [SCROLLBAR, SIDEBAR_SCROLLBAR, *MASKS.get(scene, []), *(found or [])]
    if not boxes:
        return screen
    pixels = bytearray(screen.pixels)
    for x0, y0, w, h in boxes:
        right = min(x0 + w, screen.width)
        for y in range(y0, min(y0 + h, screen.height)):
            start = (y * screen.width + x0) * 3
            pixels[start : start + (right - x0) * 3] = bytes((right - x0) * 3)
    return Screen(screen.width, screen.height, bytes(pixels))


def _seed_notifications(shell: Shell) -> None:
    """Populate NeoDesk's native notification daemon with two history entries (no popup over Settings)."""
    shell.request("notifications", action="dnd-on")
    bus = dbus.bus.BusConnection(shell.env["DBUS_SESSION_BUS_ADDRESS"])
    iface = dbus.Interface(
        bus.get_object("org.freedesktop.Notifications", "/org/freedesktop/Notifications"),
        "org.freedesktop.Notifications",
    )
    empty_actions = dbus.Array([], signature="s")
    empty_hints = dbus.Dictionary({}, signature="sv")
    # Sent oldest-first so newest-first history lists Calendar then Mail.
    iface.Notify("Mail", dbus.UInt32(0), "", "2 new messages", "", empty_actions, empty_hints, dbus.Int32(0))
    iface.Notify("Calendar", dbus.UInt32(0), "", "Standup in 5 minutes", "", empty_actions, empty_hints, dbus.Int32(0))
    shell.request("notifications", action="dnd-off")


def _ellipsized_dropdowns(shell: Shell) -> list[tuple[str, str]]:
    """Every mapped GtkDropDown label on the open Settings page that Pango ellipsized."""
    reply = shell.request("settings", action="ellipsized-dropdowns")
    if not isinstance(reply, dict):
        return []
    entries = reply.get("ellipsized")
    if not isinstance(entries, list):
        return []
    return [(str(item.get("control", "")), str(item.get("text", ""))) for item in entries if isinstance(item, dict)]


def capture_with_checks(
    tmp_path: Path, command: list[str] | None
) -> tuple[dict[str, Screen], dict[str, list[tuple[str, str]]]]:
    """Every scene's picture (masked) and any ellipsized GtkDropDown labels on that scene."""
    pictures: dict[str, Screen] = {}
    ellipsized: dict[str, list[tuple[str, str]]] = {}
    home = tmp_path / "home"
    prepare_home(home)
    # Disable GTK smooth-scroll and overshoot animations so every wheel notch lands on the exact same
    # pixel regardless of software-GL frame rate on CI runners.
    gtk4_cfg = home / ".config" / "gtk-4.0"
    gtk4_cfg.mkdir(parents=True, exist_ok=True)
    (gtk4_cfg / "settings.ini").write_text("[Settings]\ngtk-enable-animations=0\n", encoding="utf-8")
    command = private_system.seeing(system_files(tmp_path / "system"), command or [str(BINARY)])
    with (
        scenery(tmp_path) as world,
        running(
            tmp_path,
            CONFIG,
            command=command,
            extra_env=world.env(),
            programs=programs(),
            prepare=world.prepare,
        ) as shell,
    ):
        shell.pointer(*PARK)
        wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
        _seed_notifications(shell)
        scrolled_steps = 0
        for scene in scenes():
            scene.act(shell)
            if scene.name.endswith("-advanced") and scrolled_steps > 0:
                _scroll(shell, -((scrolled_steps + 1) * STEP))
            scrolled_steps = 0
            shot = still(shell)
            pictures[scene.name] = masked(shot, scene.name, machine_values(shell, scene.name))
            clipped = _ellipsized_dropdowns(shell)
            if clipped:
                ellipsized[scene.name] = clipped
            for step in range(1, MOST_STEPS + 1):
                _scroll(shell, STEP)
                following = still(shell)
                found = machine_values(shell, scene.name)
                if at_the_end(shot, following, scene.name, found):
                    break
                scrolled_steps = step
                shot = following
                name = f"{scene.name}-{step}"
                pictures[name] = masked(shot, name, found)
                clipped = _ellipsized_dropdowns(shell)
                if clipped:
                    ellipsized[name] = clipped
    return pictures, ellipsized


def capture(tmp_path: Path, command: list[str] | None) -> dict[str, Screen]:
    """Every scene's picture (masked), from ``command`` (the reference) or the native desktop process.

    Either sees the scenery's copies of the machine's settings and lights (``system_files``), not the machine's own:
    the goldens were taken on the owner's machine, and a CI runner has other settings and no lights.
    """
    pictures, _ = capture_with_checks(tmp_path, command)
    return pictures


def at_the_end(before: Screen, after: Screen, scene: str, found: list[tuple[int, int, int, int]]) -> bool:
    """Whether a scroll left the page as it was: the page ends here.

    Only what the pictures keep is compared. The overlay scrollbar's strip is left out of them because GTK may
    still be fading its indicator when the screen holds still for a moment (more so on a busy machine); compared
    in full, such a fade counted as the page having moved, and a page gained one more picture than the reference.
    """
    return masked(before, scene, found).pixels == masked(after, scene, found).pixels


def golden(name: str) -> Screen:
    """The reference's picture of scene ``name``."""
    return load(GOLDEN / f"{name}.png")


def main() -> int:
    """Write the goldens from the native desktop process."""
    sandbox.enter()
    with tempfile.TemporaryDirectory() as scratch:
        captured = capture(Path(scratch), None)
        for old in GOLDEN.glob("*.png"):
            if old.stem not in captured:
                old.unlink()
        for name, screen in captured.items():
            assert (screen.width, screen.height) == SCREEN
            save(screen, GOLDEN / f"{name}.png")
    return 0


if __name__ == "__main__":
    sys.exit(main())
