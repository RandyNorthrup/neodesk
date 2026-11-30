"""The window switcher's labels, layout and keyboard movement (as desktop-menus' window_switcher.py worked them out)."""

from pathlib import Path

import pytest
from gi.repository import Gio

from neodesk.compositor.base import Mode, Monitor, Window
from neodesk.desktop_entries import WindowApp
from neodesk.switcher import model
from neodesk.switcher.model import Area, View

EDITOR = WindowApp("Editor", Gio.ThemedIcon.new("accessories-text-editor"))
CHROME = WindowApp("Google Chrome", Gio.ThemedIcon.new("google-chrome"))
APPS = {"org.example.editor": EDITOR, "editor": EDITOR, "google-chrome": CHROME}


def window(
    wm_class: str = "", title: str = "", workspace: str = "1", initial: str = "", address: str = "0x1"
) -> Window:
    return Window(address, "id", wm_class, initial, title, workspace)


def monitor(width: int, height: int, scale: float, transform: int = 0) -> Monitor:
    return Monitor("M", "", Mode(width, height, 60.0), (), 0, 0, scale, transform, True, True, False, None)


# Labels ------------------------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("win", "name", "icon"),
    [
        (window("org.example.Editor"), "Editor", EDITOR.icon),  # matched lowercase
        (window("", initial="Editor"), "Editor", EDITOR.icon),  # no class yet: the initial one
        (window("chrome-mail.example__-Default", "Mail"), "Mail", CHROME.icon),  # a site opened as a window
        (window("brave-mail", "Mail"), "brave-mail", None),  # its browser is not installed
        (window("Unknown"), "Unknown", None),
        (window(""), "Window", None),
    ],
)
def test_windows_are_named_after_their_app(win: Window, name: str, icon: Gio.Icon | None) -> None:
    found = model.lookup(APPS, win)
    assert (found.name, found.icon) == (name, icon)


def test_special_workspaces_lose_their_prefix_and_are_marked() -> None:
    assert model.workspace_label("special:gba") == ("gba", True)
    assert model.workspace_label("3") == ("3", False)


def test_entries_are_searched_by_app_class_title_and_workspace() -> None:
    entry = model.entry_of(window("org.example.Editor", "Notes.txt", "special:scratch"), APPS)
    assert (entry.app_name, entry.workspace, entry.special) == ("Editor", "scratch", True)
    assert entry.search == "editor org.example.editor notes.txt scratch"
    entries = [entry, model.entry_of(window("Unknown", "Other", address="0x2"), APPS)]
    assert model.matching(entries, "EDIT notes") == [entry]
    assert model.matching(entries, "scratch other") == []
    assert model.matching(entries, "  ") == entries


def test_print_lines_put_the_workspace_first_and_leave_out_the_hidden_away() -> None:
    lines = model.print_lines([window("editor", "a.txt", "2"), window("x", "Game", "special:gba")], APPS)
    assert lines == ["   2  Editor  ·  a.txt"], "the Super+G overlay is shown as open nowhere"


def test_the_previous_window_starts_selected() -> None:
    first, second = (model.entry_of(window("editor", t, address=a), APPS) for t, a in (("a", "0x1"), ("b", "0x2")))
    assert model.initial_selection([first, second]) is second
    assert model.initial_selection([first]) is first
    assert model.initial_selection([]) is None


# Screen ------------------------------------------------------------------------------------------------------


def test_the_screen_is_in_logical_pixels_and_turned_when_rotated() -> None:
    assert model.screen_of(monitor(2560, 1600, 2.0)) == (1280.0, 800.0, 2.0)
    assert model.screen_of(monitor(2560, 1600, 1.6)) == (1600.0, 1000.0, 1.6)
    assert model.screen_of(monitor(1920, 1080, 1.0, transform=1)) == (1080.0, 1920.0, 1.0)
    assert model.screen_of(None) == (1280.0, 800.0, 1.0)
    assert model.aspect_of(1280, 800) == 0.625
    assert model.aspect_of(0, 800) == 10 / 16


def test_captures_are_kept_at_the_largest_size_shown() -> None:
    assert model.capture_width(720, 1280, 2.0) == 1440  # the gallery preview is the largest
    assert model.capture_width(300, 1280, 2.0) == 1280  # otherwise half the screen, in device pixels


# Layout ------------------------------------------------------------------------------------------------------

AREA = Area(1000, 600, 0.5)


def test_one_window_gets_a_large_card_but_never_more_than_the_cap() -> None:
    assert model.grid(1, AREA, (20, 40), 640) == (1, 640, 320)


def test_the_column_count_giving_the_biggest_thumbnails_wins() -> None:
    # 1 column: 193 wide (height-bound); 2: 471; 3: 301; 4: 216.
    assert model.grid(4, AREA, (20, 40), 640) == (2, 471, 235)


def test_ties_go_to_fewer_columns() -> None:
    # 1 column gives 210 px, 2 columns 210.5 px: not a pixel more, so one column stays.
    assert model.grid(2, Area(439, 438, 1.0), (0, 0), 1000) == (1, 210, 210)
    assert model.grid(2, Area(441, 438, 1.0), (0, 0), 1000) == (2, 211, 211)


def test_a_crowded_grid_keeps_a_minimum_size_and_at_most_eight_columns() -> None:
    columns, width, height = model.grid(60, AREA, (20, 40), 640)
    assert (width, height) == (model.MIN_THUMB_WIDTH, model.MIN_THUMB_WIDTH // 2)
    assert columns <= model.MAX_COLUMNS
    assert model.grid(16, Area(10000, 300, 0.1), (0, 0), 10000)[0] == model.MAX_COLUMNS


def test_gallery_preview_takes_the_room_the_filmstrip_leaves() -> None:
    assert model.gallery(3, AREA, (26, 60), (14, 14), 720) == (720, 360, 150, 75)
    # Without the cap, the height left over decides: 600 - 18 - 89 - 60 = 433 px tall at most.
    assert model.gallery(3, AREA, (26, 60), (14, 14), 5000) == (866, 433, 150, 75)
    assert model.gallery(20, AREA, (26, 60), (14, 14), 720)[2:] == (64, 32)  # shrunk to the minimum, then scrolls


def test_list_rows_shrink_to_fit_down_to_a_minimum() -> None:
    assert model.list_thumb(3, AREA, (0, 18), (0, 22)) == model.LIST_THUMB_WIDTH
    assert model.list_thumb(10, AREA, (0, 18), (0, 22)) == 72
    assert model.list_thumb(40, AREA, (0, 18), (0, 22)) == model.LIST_MIN_THUMB_WIDTH


# Keyboard ----------------------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("start", "step", "expected"),
    [
        (1, (0, 1), 3),  # down from the middle of a full row: a short row of 2 is centred under it
        (2, (0, 1), 4),
        (0, (0, 1), 3),
        (4, (0, -1), 2),  # up from the short row's right card
        (3, (0, -1), 0),
        (4, (0, 1), 4),  # nothing below the last row
        (0, (0, -1), 0),
        (4, (1, 0), 0),  # left and right go along the order and wrap
        (0, (-1, 0), 4),
        (None, (1, 0), 1),  # nothing selected counts as the first
    ],
)
def test_arrows_in_the_grid_follow_the_cards_as_drawn(start: int | None, step: tuple[int, int], expected: int) -> None:
    assert model.move(start, 5, step, 3) == expected


def test_arrows_outside_the_grid_go_along_the_order_and_wrap() -> None:
    assert model.move(4, 5, (0, 1), None) == 0
    assert model.move(0, 5, (0, -1), None) == 4


# Remembered view ---------------------------------------------------------------------------------------------


def test_the_last_view_is_remembered(tmp_path: Path) -> None:
    state = tmp_path / "state"
    assert model.saved_view(state) is View.GRID  # the first time
    model.save_view(state, View.GALLERY)
    assert model.saved_view(state) is View.GALLERY
    (state / model.VIEW_FILE).write_text("carousel\n", encoding="utf-8")
    assert model.saved_view(state) is View.GRID
    (state / model.VIEW_FILE).unlink()
    (state / model.VIEW_FILE).mkdir()
    with pytest.raises(OSError, match="directory"):
        model.saved_view(state)
