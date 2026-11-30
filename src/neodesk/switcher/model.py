"""What the window switcher shows and how it is laid out, without GTK (recreated from desktop-menus).

The windows come from the compositor, most recently focused first; each is labelled with its app's name and icon
from the desktop entries, its title and the workspace it is on. The views' sizes are worked out here from the area
they get and what their cards add around a thumbnail, so the views fit the screen without scrolling until there are
too many windows; the arrow keys move through the grid as it is drawn (rows centred).
"""

import enum
import math
from dataclasses import dataclass
from typing import TYPE_CHECKING

from neodesk.desktop_entries import WindowApp

if TYPE_CHECKING:
    from pathlib import Path

    from gi.repository import Gio

    from neodesk.compositor.base import Monitor, Window

GAP = 18
SIDE_MARGIN = 64
TOP_MARGIN = 48  # above the title
HEADER_GAP = 24  # between the header and the view
# Grid
MAX_COLUMNS = 8
MAX_SCREEN_FRACTION = 0.5  # one grid thumbnail is at most half the screen width
MIN_THUMB_WIDTH = 140  # logical px; below that the grid scrolls instead
# List
LIST_WIDTH = 820
LIST_THUMB_WIDTH = 168  # largest; rows shrink toward LIST_MIN_THUMB_WIDTH before the list scrolls
LIST_MIN_THUMB_WIDTH = 64
LIST_SPACING = 4
# Gallery
GALLERY_MAX_FRACTION = 0.72  # the preview is at most this share of the screen width
STRIP_THUMB_WIDTH = 150  # largest; shrinks toward STRIP_MIN_THUMB_WIDTH before the filmstrip scrolls
STRIP_MIN_THUMB_WIDTH = 64
STRIP_SPACING = 12

FALLBACK_SCREEN = (1280.0, 800.0, 1.0)  # when the compositor reports no output
FALLBACK_ASPECT = 10 / 16
SPECIAL_PREFIX = "special:"
FALLBACK_APP_NAME = "Window"
# Sites opened "as a window" from these browsers have a class of their own; they show the browser's icon.
SITE_WINDOW_PREFIXES = (("chrome-", "google-chrome"), ("brave-", "brave-browser"))
VIEW_FILE = "switcher-view"
TIE_MARGIN_PX = 1  # a column count must give thumbnails this much wider to beat one with fewer columns


class View(enum.StrEnum):
    """The switcher's three views (the toggle in its header, or Ctrl+1/2/3)."""

    GRID = "grid"
    LIST = "list"
    GALLERY = "gallery"


VIEWS = tuple(View)


@dataclass(frozen=True)
class Entry:
    """One window as the views show it."""

    window: Window
    app_name: str
    icon: Gio.Icon | None
    workspace: str  # the badge's text (a special workspace without its prefix)
    special: bool
    search: str  # what typed words are matched against

    @property
    def address(self) -> str:
        """The compositor's handle of the window."""
        return self.window.address

    @property
    def title(self) -> str:
        """The window's title."""
        return self.window.title


def workspace_label(name: str) -> tuple[str, bool]:
    """The badge text of workspace ``name`` and whether it is a special one (a scratchpad)."""
    return (name.removeprefix(SPECIAL_PREFIX), True) if name.startswith(SPECIAL_PREFIX) else (name, False)


def lookup(apps: dict[str, WindowApp], window: Window) -> WindowApp:
    """The app ``window`` belongs to: its class matched against the desktop entries' keys, all lowercase."""
    cls = window.wm_class or window.initial_class
    found = apps.get(cls.lower())
    if found is not None:
        return found
    for prefix, browser in SITE_WINDOW_PREFIXES:
        if cls.startswith(prefix) and browser in apps:  # an "open as window" site
            return WindowApp(window.title or cls, apps[browser].icon)
    return WindowApp(cls or FALLBACK_APP_NAME, None)


def entry_of(window: Window, apps: dict[str, WindowApp]) -> Entry:
    """``window`` labelled for the views."""
    app = lookup(apps, window)
    workspace, special = workspace_label(window.workspace)
    search = f"{app.name} {window.wm_class} {window.title} {workspace}".lower()
    return Entry(window, app.name, app.icon, workspace, special, search)


def shown(windows: list[Window]) -> list[Window]:
    """The windows shown as open: none kept on a special workspace.

    Owner, 2026-11-29: the Super+G overlay "should not show as open anywhere"; a minimised window waits in the dock.
    """
    return [w for w in windows if not w.workspace.startswith(SPECIAL_PREFIX)]


def print_lines(windows: list[Window], apps: dict[str, WindowApp]) -> list[str]:
    """``--print``: one line per window shown as open, workspace first."""
    return [f"{workspace_label(w.workspace)[0]:>4}  {lookup(apps, w).name}  ·  {w.title}" for w in shown(windows)]


def initial_selection(entries: list[Entry]) -> Entry | None:
    """The window you were on before (the second most recent), so opening and pressing Enter switches back."""
    if len(entries) > 1:
        return entries[1]
    return entries[0] if entries else None


def matching(entries: list[Entry], text: str) -> list[Entry]:
    """The entries that contain every typed word."""
    words = text.lower().split()
    return [e for e in entries if all(word in e.search for word in words)]


def screen_of(monitor: Monitor | None) -> tuple[float, float, float]:
    """(width, height, scale) of the output in logical pixels, turned when it is rotated."""
    if monitor is None:
        return FALLBACK_SCREEN
    scale = monitor.scale or 1.0
    width, height = monitor.mode.width / scale, monitor.mode.height / scale
    if monitor.transform % 2:
        width, height = height, width
    return width, height, scale


def aspect_of(width: float, height: float) -> float:
    """Height over width of a thumbnail: the screen's proportions."""
    return height / width if width else FALLBACK_ASPECT


@dataclass(frozen=True)
class Area:
    """The space the views get, and the thumbnails' proportions."""

    width: float
    height: float
    aspect: float


type Chrome = tuple[float, float]  # (width, height) a card adds around its thumbnail


def grid(count: int, area: Area, chrome: Chrome, max_w: float) -> tuple[int, int, int]:
    """(columns, thumbnail width, thumbnail height) for ``count`` cards.

    Tries every column count and keeps the one that gives the biggest thumbnails that still fit, so a few windows get
    large thumbnails and many windows get a denser grid. ``chrome`` is measured from a real card, so the grid fits
    exactly; only when even MIN_THUMB_WIDTH does not fit does it overflow (and scroll). ``max_w`` keeps a single
    thumbnail from filling the screen, so it still reads as an overview.
    """
    count = max(1, count)
    chrome_w, chrome_h = chrome

    def thumb_width(columns: int) -> float:
        rows = math.ceil(count / columns)
        by_width = (area.width - (columns - 1) * GAP) / columns - chrome_w
        by_height = ((area.height - (rows - 1) * GAP) / rows - chrome_h) / area.aspect
        return min(by_width, by_height, max_w)

    best = (1, thumb_width(1))
    for columns in range(2, min(count, MAX_COLUMNS) + 1):
        width = thumb_width(columns)
        if width > best[1] + TIE_MARGIN_PX:  # ties go to fewer columns
            best = (columns, width)
    columns, width = best[0], max(MIN_THUMB_WIDTH, math.floor(best[1]))
    return columns, width, math.floor(width * area.aspect)


def gallery(
    count: int, area: Area, preview_chrome: Chrome, strip_chrome: Chrome, max_w: float
) -> tuple[int, int, int, int]:
    """(preview width, preview height, strip thumbnail width, strip thumbnail height).

    The filmstrip's thumbnails shrink (down to STRIP_MIN_THUMB_WIDTH) until all ``count`` fit across the screen; the
    preview then takes the height the filmstrip leaves.
    """
    count = max(1, count)
    fitting = (area.width - (count - 1) * STRIP_SPACING) / count - strip_chrome[0]
    strip_w = max(STRIP_MIN_THUMB_WIDTH, min(STRIP_THUMB_WIDTH, math.floor(fitting)))
    strip_h = math.floor(strip_w * area.aspect)
    room_h = area.height - GAP - (strip_h + strip_chrome[1]) - preview_chrome[1]
    preview_w = math.floor(max(MIN_THUMB_WIDTH, min(max_w, area.width - preview_chrome[0], room_h / area.aspect)))
    return preview_w, math.floor(preview_w * area.aspect), strip_w, strip_h


def list_thumb(count: int, area: Area, row_chrome: Chrome, panel_chrome: Chrome) -> int:
    """Thumbnail width for list rows.

    As large as LIST_THUMB_WIDTH, smaller when that many rows would not fit, down to LIST_MIN_THUMB_WIDTH (then the
    list scrolls).
    """
    count = max(1, count)
    row_h = (area.height - panel_chrome[1] - (count - 1) * LIST_SPACING) / count - row_chrome[1]
    return max(LIST_MIN_THUMB_WIDTH, min(LIST_THUMB_WIDTH, math.floor(row_h / area.aspect)))


def capture_width(preview_w: int, screen_w: float, scale: float) -> int:
    """Pixels wide to keep each capture: the largest any view shows it (the views scale the same picture down)."""
    return int(max(preview_w, screen_w * MAX_SCREEN_FRACTION) * scale)


def move(index: int | None, count: int, step: tuple[int, int], grid_columns: int | None) -> int:
    """The index selected after an arrow (``step`` is (dx, dy)) from ``index`` among ``count`` shown windows.

    In the grid (``grid_columns`` given) up and down go to the card drawn above or below: rows are centred, so a
    short row is shifted right by half its missing cards. Everywhere else the selection moves along the order and
    wraps around.
    """
    dx, dy = step
    current = index if index is not None and 0 <= index < count else 0
    if grid_columns is None or not dy:
        return (current + (dx or dy)) % count
    columns = grid_columns

    def length(row: int) -> int:
        return min(columns, count - row * columns)

    def offset(row: int) -> float:
        return (columns - length(row)) / 2

    row, col = divmod(current, columns)
    target = max(0, min((count - 1) // columns, row + dy))
    shifted = round(col + offset(row) - offset(target))
    return target * columns + max(0, min(length(target) - 1, shifted))


def saved_view(state_dir: Path) -> View:
    """The view used last (grid the first time)."""
    try:
        text = (state_dir / VIEW_FILE).read_text(encoding="utf-8").strip()
    except FileNotFoundError:
        return View.GRID
    return View(text) if text in VIEWS else View.GRID


def save_view(state_dir: Path, view: View) -> None:
    """Remember ``view`` for the next time (OSError propagates: the caller logs it)."""
    state_dir.mkdir(parents=True, exist_ok=True)
    (state_dir / VIEW_FILE).write_text(view.value, encoding="utf-8")
