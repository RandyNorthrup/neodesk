# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Settings in the desktop process looks exactly as the reference did: every page against its golden.

The goldens are the Python warm host's pictures of the same scenes in the same scenery (tests/ui/settings_goldens.py):
each page as it opens and scrolled to its end, then with its Advanced settings open. A pixel may differ by TOLERANCE
on a channel and nothing more.
"""

from pathlib import Path

import pytest

from tests.ui.settings_goldens import (
    GOLDEN,
    SCROLLBAR,
    SHEET_LEFT,
    SIDEBAR_SCROLLBAR,
    at_the_end,
    capture_with_checks,
    golden,
)
from tests.ui.shell_driver import Screen
from tests.ui.shell_goldens import compare, save

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

TOLERANCE = 2
ROW = 400  # a row of pixels across the sheet
DARK = 60  # the backdrop: below this sum of channels, the sheet above it


@pytest.fixture(scope="module")
def captured(tmp_path_factory: pytest.TempPathFactory) -> tuple[dict[str, Screen], dict[str, list[tuple[str, str]]]]:
    """Every scene of the native desktop process plus any ellipsized GtkDropDown labels."""
    return capture_with_checks(tmp_path_factory.mktemp("settings"), None)


@pytest.fixture(scope="module")
def pictures(captured: tuple[dict[str, Screen], dict[str, list[tuple[str, str]]]]) -> dict[str, Screen]:
    """Every scene of the native desktop process (taken once for the module's tests)."""
    return captured[0]


def test_no_dropdown_label_is_ellipsized(
    captured: tuple[dict[str, Screen], dict[str, list[tuple[str, str]]]],
) -> None:
    """Every GtkDropDown across all Settings pages fits its selected label without Pango ellipsization."""
    _, ellipsized = captured
    assert ellipsized == {}, f"Ellipsized GtkDropDown labels at 1280x800: {ellipsized}"


def test_every_page_matches_the_reference_pixel_for_pixel(pictures: dict[str, Screen], tmp_path: Path) -> None:
    expected = sorted(p.stem for p in GOLDEN.glob("*.png"))
    extra = sorted(set(pictures) - set(expected))
    missing = sorted(set(expected) - set(pictures))
    assert sorted(pictures) == expected, (
        f"the same scenes, each page as long as the reference's (extra={extra}, missing={missing})"
    )
    different = {}
    for name, native in pictures.items():
        save(native, tmp_path / "native" / f"{name}.png")  # kept beside the test's log for a look
        diff = compare(golden(name), native, TOLERANCE)
        if diff.pixels:
            different[name] = diff
    assert different == {}, f"pictures in {tmp_path / 'native'}: {different}"


def sheet_left(picture: Screen) -> int:
    """Where the sheet starts on the row ROW."""
    return next(x for x in range(picture.width) if sum(picture.at(x, ROW)) > DARK)


def test_every_page_keeps_the_sheet_at_its_one_size(pictures: dict[str, Screen]) -> None:
    """A long option (a date format) widened the reference's sheet, and every page with it (fixed in both)."""
    widths = {name: sheet_left(picture) for name, picture in pictures.items()}
    assert {name: left for name, left in widths.items() if left != SHEET_LEFT} == {}


def test_a_page_ends_where_a_scroll_changed_only_what_the_pictures_leave_out() -> None:
    """The fading scrollbar indicator is no page movement (it gave pages one more picture than the reference)."""
    width, height = 1280, 800

    def lit(x: int, y: int) -> Screen:
        pixels = bytearray(width * height * 3)
        pixels[(y * width + x) * 3] = 255
        return Screen(width, height, bytes(pixels))

    dark = Screen(width, height, bytes(width * height * 3))
    assert at_the_end(dark, lit(SCROLLBAR[0] + 1, SCROLLBAR[1] + 1), "dock", [])
    assert at_the_end(dark, lit(SIDEBAR_SCROLLBAR[0] + 1, SIDEBAR_SCROLLBAR[1] + 1), "about", [])
    assert not at_the_end(dark, lit(600, 300), "dock", [])
