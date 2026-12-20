# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's look against Files' look spec (AC-FILES-1-6): every Core surface, dark and light, at 1x and 2x.

What is on screen is read from the program itself (the ``boxes`` request: each shown widget's box, font and colour)
and from the screen's pixels, and compared with the values ``tests/conformance/make_files_style.py`` took from
``files_look_spec.json`` into ``fluent.css``, resolved here independently of GTK. Sizes, spacing, fonts and text
colours must be exact; a box whose size follows its text may differ by 1 px. The backdrop without a wallpaper picture
is Mica's solid tint (#202020 dark, #F3F3F3 light), over which Files' translucent fills are composited.

Not measured, so the owner's to judge: the proportions of drawn icons, WinUI's gradient strokes (left out: GTK draws
no gradient inside a rounded border), shadows, a CSS opacity (the Details columns'), corner radii, and the
accent-coloured parts (NeoDesk's accent, not Windows').
"""

import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import tomllib
from collections.abc import Callable
from dataclasses import dataclass, field
from functools import partial
from itertools import pairwise
from pathlib import Path
from typing import Any

import pytest

from tests.ui import explorer_driver, shell_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import focused, row, select, wait_title

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

STYLE = explorer_driver.ROOT / "crates" / "neodesk-explorer" / "src" / "style" / "fluent.css"
PALETTE = explorer_driver.ROOT / "crates" / "neodesk-explorer" / "icons" / "palette.css"
# SidebarView's PaneBackground, behind the sidebar and the content (PaneChromeFloating), and the sidebar's card on it
VIEW = "sidebar-floating-background"
PANE = (VIEW, "sidebar-pane-background")
SOLID = {"dark": (0x20, 0x20, 0x20), "light": (0xF3, 0xF3, 0xF3)}  # Mica's tint: the backdrop with no picture
CHANNEL_TOLERANCE = 2  # rounding of a translucent fill, and GTK's colour conversion
TEXT_TOLERANCE = 1.0  # a box as big as its text
EXACT = 0.01
SWAYMSG = "/usr/bin/swaymsg"
SCALES = (1, 2)
THEMES = ("dark", "light")
VAR = re.compile(r"var\(--([A-Za-z0-9_-]+)\)")
RGBA = re.compile(r"rgba\((\d+), (\d+), (\d+), ([\d.]+)\)")
# What Files sets in code, not in XAML: LayoutSizeKindHelper.cs (its defaults: Details Small, Grid Large)
DETAILS_ROW, DETAILS_ICON, GRID_TILE, GRID_ICON = 36, 16, 220, 128
# WinUI's TabViewItemMaxWidth; DrivesWidget.xaml's MinItemWidth and MinItemHeight (a layout's, not an element's)
TAB_WIDTH, DRIVE_CARD = 240, (240, 72)
APPBAR_LABEL = "New"
ROOT_PICTURE, ROOT_PADDING = 16, (16, 8)
CHOICE_WIDTH, GAP = 200, 12  # FilesystemOperationDialog.xaml's ComboBoxes and ColumnSpacing
RING_STROKE = 4  # ProgressRing's ProgressRingStrokeThickness
SEEN = 24  # a line's difference from what it is on (the three channels together) that an eye sees
FILE_ICONS = "Win11"  # crates/neodesk-explorer/src/icons.rs
DETAILS_STEPS, SMALLEST_DETAILS_ICON = 5, 16  # views.rs: DETAILS_SIZES
FILE_ICON_THEMES = Path(os.environ.get("NEODESK_FILE_ICONS", "/usr/share/icons"))  # where the theme is
KINDS = (
    *(
        "note.txt",
        "readme.md",
        "page.html",
        "paper.pdf",
        "picture.png",
        "photo.jpg",
        "film.mp4",
        "song.mp3",
        "archive.zip",
    ),
    *(
        "archive.7z",
        "letter.docx",
        "sheet.xlsx",
        "slides.pptx",
        "letter.odt",
        "script.py",
        "run.sh",
        "main.rs",
        "data.json",
    ),
    *("program.exe", "font.ttf", "disk.iso", "unknown.xyz"),
)
APPBAR_OPTIONS = 46  # Toolbar.xaml's MinWidth
HEADER_END = 12  # DataGridHeader.xaml's Button: Padding 12,12,12,0, the sort caret in its last (Auto) column
HEADER_BEFORE = 2  # a column's title is 8 in (12, and the header's margin of -4), its cells' text 10 in
SEMIBOLD = 600
TEXT_STARTS = 4  # how far into its label a text's first stroke may be
TOOLTIP_AFTER_S = 6.0
SCROLL_ENDS_S = 1.0  # a scroll is animated
MENU_ICON = 16
CHEVRON = 0.3  # of its box, at most: a chevron is a thin line, a square 12 px wide is more
MENU_GAP = 12  # a menu's shadow and its distance from what it is of
HYPHEN_RUN = 4  # pixels: an "l" is a stroke of 2, a hyphen is longer
LONG_NAME = "l" * 120  # one word with no place to break
# the rows' keys: Cut, Copy, Rename, Delete and Properties are the primary row's icons, whose keys are not shown
# (FastContextFlyout: KeyboardAcceleratorPlacementMode.Hidden)
MENU_KEYS = ["Ctrl+Shift+C"]
PRIMARY_ROW_MARGIN = 2  # PrimaryCommandMenuFlyoutItemTemplate: Margin="4,2"
SIDEBAR_CHEVRON_COLUMN = 16  # SidebarStyles.xaml: ChevronColumnDefinition Width="16", kept on every item
SECTION_GAP = 12  # FlatSidebarItem.SectionGapMargin: above a section that follows an open one
PRESENTER_PADDING = 2  # WinUI's MenuFlyoutPresenterThemePadding (a style's, not a token)

Rgb = tuple[int, int, int]


def tokens(theme: str) -> dict[str, str]:
    """``fluent.css``'s (and the icon palette's) custom properties for ``theme``."""
    found: dict[str, str] = {}
    for sheet in (STYLE, PALETTE):
        text = sheet.read_text(encoding="utf-8")
        block = text.split(f".fluent-{theme} {{", 1)[1].split("}", 1)[0]
        found |= dict(re.findall(r"--([A-Za-z0-9_-]+): ([^;]+);", block))
    return found


def _default_accent() -> tuple[int, int, int]:
    """The default theme's accent, from the crate's own theme file."""
    theme_file = explorer_driver.ROOT / "crates" / "neodesk-core" / "src" / "theme" / "builtin" / "slate.toml"
    parsed = tomllib.loads(theme_file.read_text(encoding="utf-8"))
    accent = str(parsed.get("accent") or parsed["colors"]["accent"])
    return (int(accent[1:3], 16), int(accent[3:5], 16), int(accent[5:7], 16))


def _mix(colour: tuple[int, int, int], other: tuple[int, int, int], amount: float) -> tuple[int, int, int]:
    """Per-channel mix with ties-to-even rounding, as the Rust theme model does."""
    return (
        round(colour[0] + (other[0] - colour[0]) * amount),
        round(colour[1] + (other[1] - colour[1]) * amount),
        round(colour[2] + (other[2] - colour[2]) * amount),
    )


def _hex(colour: tuple[int, int, int]) -> str:
    return "#{:02x}{:02x}{:02x}".format(*colour)


@dataclass
class Spec:
    """The spec's values for one theme."""

    theme: str
    table: dict[str, str] = field(init=False)

    def __post_init__(self) -> None:
        self.table = tokens(self.theme)
        # the accent family, as File Explorer derives it (style.rs: Fluent's steps from the NeoDesk theme's accent)
        accent = _default_accent()
        for step, amount in enumerate((0.25, 0.5, 0.75), 1):
            self.table[f"SystemAccentColorLight{step}"] = _hex(_mix(accent, (255, 255, 255), amount))
            self.table[f"SystemAccentColorDark{step}"] = _hex(_mix(accent, (0, 0, 0), amount))

    def value(self, name: str) -> str:
        value = self.table[name]
        while match := VAR.search(value):
            value = value.replace(match.group(0), self.table[match.group(1)])
        return value

    def px(self, name: str) -> float:
        """A length."""
        return float(self.value(name).removesuffix("px"))

    def sides(self, name: str) -> tuple[float, float, float, float]:
        """A thickness: top, right, bottom, left."""
        top, right, bottom, left = (float(part.removesuffix("px")) for part in self.value(name).split())
        return top, right, bottom, left

    def rgba(self, name: str) -> tuple[float, float, float, float]:
        value = self.value(name)
        if value.startswith("#"):
            return int(value[1:3], 16), int(value[3:5], 16), int(value[5:7], 16), 1.0
        match = RGBA.fullmatch(value)
        assert match, f"{name} is {value}"
        red, green, blue, alpha = match.groups()
        return int(red), int(green), int(blue), float(alpha)

    def over(self, *names: str) -> Rgb:
        """The fills ``names``, each drawn over the one before, the first over the backdrop."""
        under: tuple[float, ...] = SOLID[self.theme]
        for name in names:
            *colour, alpha = self.rgba(name)
            under = tuple(c * alpha + u * (1 - alpha) for c, u in zip(colour, under, strict=True))
        red, green, blue = (round(c) for c in under)
        return red, green, blue


@dataclass
class Box:
    """One shown widget, its box in its window's logical pixels."""

    data: dict[str, Any]
    x: float
    y: float
    w: float
    h: float

    @property
    def right(self) -> float:
        return self.x + self.w

    @property
    def bottom(self) -> float:
        return self.y + self.h

    def inside(self, other: Box) -> bool:
        """Whether this box lies within ``other``, in the same window (boxes are measured in their own window)."""
        return (
            self.data["window"] == other.data["window"]
            and other.x <= self.x
            and self.right <= other.right
            and other.y <= self.y
            and self.bottom <= other.bottom
        )


class Screen:
    """What is on screen at one moment."""

    def __init__(self, explorer: Explorer) -> None:
        self.explorer = explorer
        self.all = explorer.boxes()
        offsets = {b["window"]: b["box"][:2] for b in self.all if b["depth"] == 0}
        self.boxes = []
        for b in self.all:
            left, top = offsets[b["window"]]
            x, y, w, h = b["box"]
            dx, dy = b["at"] if b["popup"] else (0, 0)
            self.boxes.append(Box(b, x + dx - left, y + dy - top, w, h))

    def many(self, cls: str, window: str = "") -> list[Box]:
        return [b for b in self.boxes if cls in b.data["classes"] and window in b.data["window"]]

    def one(self, cls: str, index: int = 0, window: str = "") -> Box:
        found = self.many(cls, window)
        assert len(found) > index, f"no {cls} [{index}] on screen"
        return found[index]

    def below(self, outer: Box) -> list[Box]:
        """The widgets below ``outer``."""
        start = self.boxes.index(outer) + 1
        depth = outer.data["depth"]
        end = next((i for i in range(start, len(self.boxes)) if self.boxes[i].data["depth"] <= depth), len(self.boxes))
        return self.boxes[start:end]

    def inside(self, outer: Box, match: Callable[[Box], bool]) -> Box:
        """The first widget below ``outer`` that matches."""
        for box in self.below(outer):
            if match(box):
                return box
        msg = f"nothing such in {outer.data['node']} {outer.data['classes']}"
        raise AssertionError(msg)

    def label(self, outer: Box, text: str | None = None) -> Box:
        return self.inside(outer, lambda b: b.data["text"] is not None and text in {None, b.data["text"]})

    def node(self, outer: Box, name: str) -> Box:
        return self.inside(outer, lambda b: bool(b.data["node"] == name))


def origin(explorer: Explorer, title: str) -> tuple[int, int]:
    """Where the window called ``title`` is on the screen (logical pixels)."""
    sock = next(explorer.shell.session.runtime_dir.glob("sway-ipc.*.sock"))
    tree = json.loads(
        subprocess.run(  # noqa: S603 - the test compositor's own swaymsg
            [SWAYMSG, "-s", str(sock), "-t", "get_tree"], env=explorer.shell.env, capture_output=True, check=True
        ).stdout
    )
    stack = [tree]
    while stack:
        node = stack.pop()
        if node.get("name") == title and node.get("app_id"):
            return node["rect"]["x"] + node["window_rect"]["x"], node["rect"]["y"] + node["window_rect"]["y"]
        stack += node.get("nodes", []) + node.get("floating_nodes", [])
    msg = f"the window {title!r} is not on the screen"
    raise AssertionError(msg)


class Check:
    """Collects every difference from the spec."""

    def __init__(self, explorer: Explorer, spec: Spec, scale: int) -> None:
        self.explorer, self.spec, self.scale = explorer, spec, scale
        self.wrong: list[str] = []
        self.count = 0

    def size(self, what: str, found: float, wanted: float, tolerance: float = EXACT) -> None:
        self.count += 1
        if abs(found - wanted) > tolerance:
            self.wrong.append(f"{what}: {found:g}, spec {wanted:g}")

    def equal(self, what: str, found: object, wanted: object) -> None:
        self.count += 1
        if found != wanted:
            self.wrong.append(f"{what}: {found}, not {wanted}")

    def px(self, what: str, found: float, token: str, tolerance: float = EXACT) -> None:
        self.size(f"{what} ({token})", found, self.spec.px(token), tolerance)

    def font(self, what: str, label: Box, size: str, weight: str | None = None) -> None:
        self.px(f"{what} font", label.data["font_px"], size)
        if weight is not None:
            self.size(f"{what} weight ({weight})", label.data["font_weight"], float(self.spec.value(weight)))

    def text(self, what: str, label: Box, token: str) -> None:
        """A text's colour."""
        self.count += 1
        *colour, alpha = self.spec.rgba(token)
        found = [round(c * 255) for c in label.data["color"][:3]]
        opacity = label.data["color"][3]
        if max(abs(a - b) for a, b in zip(found, colour, strict=True)) > 1 or abs(opacity - alpha) > EXACT:
            self.wrong.append(f"{what} text ({token}): {found} {opacity:.2f}, spec {colour} {alpha}")

    def fill(self, what: str, box: Box, at: tuple[float, float], *fills: str) -> None:
        """The colour drawn at ``at`` in ``box`` (from its right or bottom when negative)."""
        self.count += 1
        left, top = origin(self.explorer, box.data["window"])
        x = box.x + (at[0] if at[0] >= 0 else box.w + at[0])
        y = box.y + (at[1] if at[1] >= 0 else box.h + at[1])
        found = self.explorer.shell.screen().at(round((left + x) * self.scale), round((top + y) * self.scale))
        wanted = self.spec.over(*fills)
        if any(abs(a - b) > CHANNEL_TOLERANCE for a, b in zip(found, wanted, strict=True)):
            self.wrong.append(f"{what} fill ({' over '.join(reversed(fills)) or 'backdrop'}): {found}, spec {wanted}")


def tab_bar(c: Check) -> None:
    s = Screen(c.explorer)
    bar, tab = s.one("explorer-titlebar"), s.one("explorer-tab")
    content, icon, close = s.one("explorer-tab-content"), s.one("explorer-tab-icon"), s.one("explorer-tab-close")
    title = s.label(tab)
    c.px("tab height", tab.h, "tab-min-height")
    c.size("tab width (WinUI TabViewItemMaxWidth)", tab.w, TAB_WIDTH)
    c.size("tab strip margin (compact NeoDesk titlebar)", tab.y - bar.y, 3)
    c.size("tab padding left", icon.x - content.x, c.spec.sides("tab-padding-selected")[3])
    c.size("tab padding right", content.right - close.right, c.spec.sides("tab-padding-selected")[1])
    c.px("tab icon width", icon.w, "tab-icon-width")
    c.px("tab icon height", icon.h, "tab-icon-height")
    c.size("tab icon margin", title.x - icon.right, c.spec.sides("tab-icon-margin")[1])
    c.size("tab close margin", close.x - title.right, c.spec.sides("tab-close-button-margin")[3])
    c.font("tab title", title, "TabViewItemHeaderFontSize", "tab-font-weight-selected")
    c.text("tab title", title, "tab-foreground-selected")
    add = s.one("explorer-tab-add")
    c.px("add width", add.w, "tabbar-add-button-width")
    c.px("add height", add.h, "tabbar-add-button-height")
    c.fill("selected tab", tab, (-60, 4), "tabbar-strip-background", "tab-background-selected")


def navigation_bar(c: Check, *, crumbs: bool) -> None:
    s = Screen(c.explorer)
    bar = s.one("explorer-navbar")
    c.px("bar height", bar.h, "nav-bar-height")
    buttons = s.many("explorer-nav-button")
    c.size("bar padding", buttons[0].x - bar.x, c.spec.sides("nav-bar-padding")[3])
    for number, button in enumerate(buttons):
        c.px(f"nav button {number} width", button.w, "nav-button-width")
        c.px(f"nav button {number} height", button.h, "nav-button-height")
    for a, b in pairwise(buttons[:4]):
        c.size("nav buttons' spacing", b.x - a.right, c.spec.px("nav-buttons-spacing"))
    omnibar = s.one("explorer-omnibar")
    c.px("omnibar height", omnibar.h, "omnibar-height")
    c.size("omnibar centred", omnibar.y - bar.y, (c.spec.px("nav-bar-height") - c.spec.px("omnibar-height")) / 2)
    mode = s.one("explorer-omnibar-mode")
    c.px("omnibar mode width", mode.w, "omnibar-mode-button-width")
    c.px("omnibar mode height", mode.h, "omnibar-mode-height")
    c.fill("bar", bar, (2, 2), "nav-bar-background")
    c.fill("omnibar", omnibar, (omnibar.w * 0.75, 6), "nav-bar-background", "omnibar-background")
    if crumbs:
        root, crumb = s.one("explorer-crumb-root"), s.one("explorer-crumb")
        chevron = s.one("explorer-crumb-chevron", 1)  # the root's, the first step's
        picture, name = s.node(root, "image"), s.label(crumb)
        c.size("root item's picture (NavigationToolbar.xaml)", picture.w, ROOT_PICTURE)
        c.size("root item padding (BreadcrumbBarRootItemPadding)", picture.x - root.x, ROOT_PADDING[0])
        c.size("root item padding after", root.right - picture.right, ROOT_PADDING[1])
        c.px("root item height", root.h, "breadcrumb-item-height")
        c.px("breadcrumb height", crumb.h, "breadcrumb-item-height")
        c.px("breadcrumb chevron height", chevron.h, "breadcrumb-item-height")
        c.size("breadcrumb padding", name.x - crumb.x, c.spec.sides("breadcrumb-item-padding")[3])
        c.size("breadcrumb chevron margin", chevron.x - crumb.right, c.spec.sides("breadcrumb-chevron-margin")[3])
        c.font("breadcrumb", name, "breadcrumb-item-font-size", "breadcrumb-item-font-weight")
        c.text("breadcrumb", name, "breadcrumb-item-foreground")


def toolbar(c: Check) -> None:
    s = Screen(c.explorer)
    bar = s.one("explorer-toolbar")
    border = c.spec.sides("toolbar-border-width")
    c.size("toolbar height", bar.h, c.spec.px("appbar-button-compact-min-height") + border[0] + border[2])
    for button in s.many("explorer-appbar"):
        c.px("toolbar button height", button.h, "appbar-button-compact-min-height")
    new = s.one("explorer-appbar-labelled")
    c.font("toolbar label", s.label(new, APPBAR_LABEL), "appbar-button-label-size")
    c.text("toolbar label", s.label(new, APPBAR_LABEL), "appbar-button-foreground")
    icon, label = s.node(new, "image"), s.label(new, APPBAR_LABEL)
    c.size("toolbar label in the middle of its icon", label.y + label.h / 2, icon.y + icon.h / 2, TEXT_TOLERANCE)
    options = s.many("explorer-appbar-options")
    for button in options:
        c.size("selection, sort and layout width (Toolbar.xaml: MinWidth 46)", button.w, APPBAR_OPTIONS)
    labels = [b.data["text"] for button in options for b in s.boxes if b.data["node"] == "label" and b.inside(button)]
    c.equal("selection, sort and layout labels (Toolbar.xaml: LabelPosition Collapsed)", labels, [])
    c.size("toolbar padding", new.x - bar.x, border[3] + c.spec.sides("toolbar-commandbar-padding")[3])
    c.fill("toolbar", bar, (bar.w * 0.6, 4), VIEW, "toolbar-background")


def sidebar(c: Check) -> None:
    """SidebarView with PaneChromeFloating, which MainPage's UseFloatingPaneStyle gives every display mode."""
    s = Screen(c.explorer)
    column, pane, items = s.one("explorer-sidebar-column"), s.one("explorer-sidebar-pane"), s.one("explorer-sidebar")
    c.px("sidebar width", column.w, "sidebar-width")
    margin, border = c.spec.sides("sidebar-floating-margin"), c.spec.sides("sidebar-floating-border-width")
    c.size("sidebar pane's margin, left", pane.x - column.x, margin[3])
    c.size("sidebar pane's margin, right", column.right - pane.right, margin[1])
    c.size("sidebar items' margin", items.x - pane.x, border[3] + c.spec.sides("sidebar-floating-items-margin")[3])
    c.size("sidebar padding", items.y - pane.y, border[0] + c.spec.sides("sidebar-floating-scroller-padding")[0])
    footer = s.one("explorer-sidebar-footer")  # Settings, below the scrolled list (SB-15)
    rows = [b for b in s.boxes if b.data["node"] == "row" and b.x < pane.right and b.y < footer.y]
    pitch = c.spec.px("sidebar-item-height") + sum(c.spec.sides("sidebar-item-margin")[::2])
    for a, b in pairwise(rows):
        c.px("sidebar row height", a.h, "sidebar-item-height")
        gap = SECTION_GAP if "explorer-sidebar-gap" in b.data["classes"] else 0
        c.size("sidebar rows' pitch", b.y - a.y, pitch + gap)
    item = s.one("explorer-sidebar-item")
    icon, label = s.node(item, "image"), s.label(item)
    left = c.spec.sides("sidebar-item-padding")[3] + c.spec.sides("sidebar-item-icon-margin")[3]
    c.size("sidebar icon's place", icon.x - rows[0].x, left + SIDEBAR_CHEVRON_COLUMN)
    c.px("sidebar icon", icon.w, "sidebar-item-icon-size")
    c.size("sidebar label's place", label.x - icon.right, c.spec.sides("sidebar-item-label-margin")[3])
    c.font("sidebar item", label, "BodyTextBlockFontSize")
    c.text("sidebar item", label, "TextFillColorPrimaryBrush")
    header = s.one("explorer-sidebar-header")
    weight = float(c.spec.value("sidebar-section-label-weight"))
    c.size("sidebar header weight", s.label(header).data["font_weight"], weight)
    icon, label = s.one("explorer-sidebar-section-icon"), s.label(header)
    chevron = s.one("explorer-sidebar-chevron")
    c.size("sidebar header's chevron's place", chevron.x - header.x, 0)
    place = left - c.spec.sides("sidebar-item-padding")[3] + SIDEBAR_CHEVRON_COLUMN
    c.size("sidebar header's icon's place", icon.x - header.x, place)
    c.px("sidebar header's icon", icon.w, "sidebar-item-icon-size")
    c.size("sidebar header's place", label.x - icon.right, c.spec.sides("sidebar-section-label-margin")[3])
    c.fill("sidebar pane", rows[0], (6, rows[0].h * 2 + 8), *PANE)


def pill(c: Check, what: str, item: Box, left: float, *background: str) -> None:
    """WinUI's selection indicator: 3 by 16, rounded, ``left`` in and in the middle; nothing above or below it."""
    middle = item.h / 2
    c.fill(f"{what} selection indicator", item, (left + 1, middle), "AccentFillColorDefaultBrush")
    c.fill(f"{what} selection indicator's end", item, (left + 1, middle + 6), "AccentFillColorDefaultBrush")
    c.fill(f"{what}, below its selection indicator", item, (left + 2, middle + 11), *background)


def home(c: Check) -> None:
    s = Screen(c.explorer)
    item = s.one("explorer-sidebar-item")
    selected = s.one("explorer-current")
    c.text("selected sidebar item", s.label(item), "TextFillColorPrimaryBrush")
    c.fill("selected sidebar item", selected, (-6, selected.h / 2), *PANE, "sidebar-item-background-selected")
    pill(c, "sidebar", selected, 0, *PANE, "sidebar-item-background-selected")
    title = s.many("explorer-home-header")[-1]
    c.font("section", title, "home-header-size", "home-header-weight")
    c.text("section", title, "home-header-foreground")
    card, name = s.one("explorer-card-button"), s.one("explorer-drive-name")
    body, space = s.one("explorer-drive-card"), s.one("explorer-drive-space")
    icon = s.node(body, "image")
    bar = (s.many("explorer-drive-bar") + s.many("explorer-drive-full"))[0]  # as full as the test machine's disk is
    c.size("drive card width", card.w, DRIVE_CARD[0])
    c.size("drive card height", card.h, DRIVE_CARD[1], TEXT_TOLERANCE)
    c.size("drive card padding", icon.x - card.x, c.spec.sides("home-drive-padding")[3])
    c.px("drive icon", icon.w, "home-drive-icon-size")
    c.size("drive card spacing", name.x - icon.right, c.spec.px("home-drive-spacing"))
    c.font("drive name", name, "home-drive-name-size", "home-drive-name-weight")
    c.font("drive space", space, "home-drive-space-size")
    c.text("drive name", name, "ButtonForeground")
    c.size("drive bar (Windows 11 capacity bar height)", bar.h, 14)
    c.size("cards' margin", card.x - s.one("explorer-home").x, c.spec.sides("ExpanderContentPadding")[3])
    c.fill("drive card", card, (-10, 6), VIEW, "home-card-background")


def details(c: Check) -> None:
    s = Screen(c.explorer)
    view, pane = s.one("explorer-details"), s.one("explorer-layout")
    header = s.node(view, "header")
    c.px("header height", header.h, "details-header-height")
    c.size(
        "header after the toolbar", pane.y - s.one("explorer-toolbar").bottom, c.spec.sides("main-toolbar-margin")[2]
    )
    title = s.label(header, "Name")
    c.font("header", title, "details-column-font-size")
    cell = s.one("explorer-name-cell")
    icon, name = s.node(cell, "image"), s.label(cell)
    c.size("header weight (SemiBold)", title.data["font_weight"], SEMIBOLD)
    c.text("header", title, "TextFillColorTertiaryBrush")
    c.size("header over the names", title.x, name.x - HEADER_BEFORE)
    # DataGridHeader.xaml: the title fills the header (*) and the sort caret is at its end (Auto), inside its padding
    sorted_by = s.node(header, "button")
    caret = next(b for b in s.below(sorted_by) if b.data["node"] == "sort-indicator" and b.w > 0)
    c.size("the sort caret at its header's end, not touching the title", sorted_by.right - caret.right, HEADER_END)
    c.size("a title's text at its start, as wide as its header is (xalign)", title.data["xalign"], 0)
    line = [b for b in s.many("explorer-detail-cell") if abs(b.y - name.y) < DETAILS_ROW / 2]
    for column_title, text in zip(("Date modified", "Type", "Size"), line, strict=True):
        c.size(f"header over {column_title}", s.label(header, column_title).x, text.x - HEADER_BEFORE)
    amount = next(b for b in s.many("explorer-detail-cell") if b.data["text"] == "17 B")
    c.size("sizes start where their column does, as all columns do", ink(c.explorer, amount, c.scale), 0, TEXT_STARTS)
    rows = [b for b in s.boxes if b.data["node"] == "row" and b.x > pane.x]
    c.size("list padding", rows[0].x - view.x, c.spec.sides("details-list-padding")[3])
    for item in rows:
        c.size("row height (DetailsViewSizeKind.Small)", item.h, DETAILS_ROW)
    c.size("icon (DetailsViewSizeKind.Small)", icon.w, DETAILS_ICON)
    c.size("name padding", name.x - icon.right, c.spec.sides("details-name-padding")[3])
    c.font("name", name, "details-name-font-size")
    c.text("name", name, "TextFillColorPrimaryBrush")
    column = s.one("explorer-detail-cell")
    c.font("column", column, "details-name-font-size")
    chosen = next(b for b in rows if b.data["selected"])
    c.text("selected row's name", s.inside(chosen, lambda b: b.data["text"] == "notes.md"), "TextFillColorPrimaryBrush")
    c.fill("selected row", chosen, (chosen.w * 0.45, 6), VIEW, "SubtleFillColorSecondaryBrush")
    status = s.one("explorer-statusbar")
    c.px("status bar height", status.h, "statusbar-min-height")
    text = s.label(status)
    c.size("status bar padding", text.x - status.x, c.spec.sides("statusbar-padding")[3])
    c.font("status bar", text, "statusbar-text-size")
    c.text("status bar", text, "statusbar-text-foreground")
    chosen = next(b for b in rows if b.data["selected"])
    pill(c, "details", chosen, 4, VIEW, "SubtleFillColorSecondaryBrush")
    said = next(b for b in s.boxes if b.data["node"] == "label" and b.inside(chosen))
    c.text("selected row", said, "TextFillColorPrimaryBrush")


def ink(explorer: Explorer, label: Box, scale: int) -> float:
    """How far into ``label`` the first stroke of its text is."""
    left, top = origin(explorer, label.data["window"])
    screen = explorer.shell.screen()
    x0, y0 = round((left + label.x) * scale), round((top + label.y) * scale)
    back = screen.at(x0, y0)
    for x in range(round(label.w * scale)):
        for y in range(round(label.h * scale)):
            if sum(abs(a - b) for a, b in zip(screen.at(x0 + x, y0 + y), back, strict=True)) >= SEEN:
                return x / scale
    return label.w


def drawn(explorer: Explorer, box: Box) -> float:
    """How much of ``box`` is not what is behind it."""
    left, top = origin(explorer, box.data["window"])
    screen = explorer.shell.screen()
    x0, y0, w, h = round(left + box.x), round(top + box.y), round(box.w), round(box.h)
    back = screen.at(x0 - 1, y0 - 1)
    seen = sum(
        sum(abs(a - b) for a, b in zip(screen.at(x0 + x, y0 + y), back, strict=True)) >= SEEN
        for x in range(w)
        for y in range(h)
    )
    return seen / max(1, w * h)


def tooltip(c: Check) -> None:
    """WinUI's ToolTip: the in-app Acrylic's fallback, so that nothing behind it is read through it."""
    button = Screen(c.explorer).many("explorer-nav-button")[0]
    left, top = origin(c.explorer, button.data["window"])
    c.explorer.shell.pointer(left + button.x + button.w / 2, top + button.y + button.h / 2)
    shown = c.explorer.wait(lambda: any(b["node"] == "tooltip" for b in c.explorer.boxes()), TOOLTIP_AFTER_S)
    c.equal("a tooltip is shown", shown, True)
    if shown:
        tip = next(b for b in Screen(c.explorer).boxes if b.data["node"] == "tooltip")
        c.fill("tooltip", tip, (4, tip.h / 2), "AcrylicInAppFillColorDefaultBrush")
    c.explorer.shell.pointer(1270, 790)


def grid(c: Check) -> None:
    s = Screen(c.explorer)
    tile, name = s.one("explorer-grid-tile"), s.one("explorer-grid-name")
    picture = s.one("explorer-grid-picture")
    c.size("tile width (GridViewSizeKind.Large)", tile.w, GRID_TILE)
    c.size("picture margin", picture.x - tile.x, c.spec.sides("grid-picture-margin")[3])
    c.size("picture (GetIconSize)", picture.data["icon_px"], GRID_ICON)
    c.size("picture and its margin are square", picture.h, picture.w)
    c.size("name below the picture", name.y - picture.bottom, c.spec.sides("grid-picture-margin")[2])
    c.size("name margin", name.x - tile.x, c.spec.sides("grid-name-margin")[3], TEXT_TOLERANCE)
    c.px("name height", name.h, "grid-name-height")
    c.font("name", name, "grid-name-size")
    c.text("name", name, "TextFillColorPrimaryBrush")


def grid_selection(c: Check) -> None:
    """A selected tile has the accent drawn round it, 2 wide (GridLayoutPage.xaml), and no mark at its side."""
    s = Screen(c.explorer)
    tile = next(b for b in s.boxes if b.data["node"] == "child" and b.data["selected"])
    for what, at in (("left", (1, tile.h / 2)), ("top", (tile.w / 2, 1)), ("right", (-2, tile.h / 2))):
        c.fill(f"selected tile's border, {what}", tile, at, "AccentFillColorDefaultBrush")
    c.fill("selected tile", tile, (6, tile.h / 2), VIEW, "CardBackgroundFillColorDefaultBrush")


def press(explorer: Explorer, box: Box, button: str = "left") -> None:
    """Click ``box`` with the pointer."""
    left, top = origin(explorer, box.data["window"])
    explorer.shell.click(left + box.x + box.w / 2, top + box.y + box.h / 2, button)


def not_ringed(c: Check, what: str, box: Box, *fills: str) -> None:
    """No keyboard ring round ``box``: inside its edge is its own fill."""
    c.explorer.shell.pointer(1270, 790)
    c.fill(f"{what}, opened with the pointer: no keyboard ring", box, (1, box.h / 2), *reversed(fills))


def menu_by_pointer(c: Check) -> None:
    s = Screen(c.explorer)
    name = next(b for b in s.boxes if b.data["text"] == "notes.md" and b.data["node"] == "label")
    press(c.explorer, name, "right")
    assert c.explorer.wait(lambda: any("explorer-menu-item" in b["classes"] for b in c.explorer.boxes()))
    first = Screen(c.explorer).many("explorer-menu-item")[0]
    not_ringed(c, "a menu's first item", first, "AcrylicBackgroundFillColorDefaultBrush-TintColor")


def empty(c: Check, icon: Box) -> bool:
    """Whether nothing is drawn in ``icon``'s place."""
    return ink(c.explorer, icon, c.scale) >= icon.w


def menu(c: Check) -> None:
    s = Screen(c.explorer)
    item = s.many("explorer-menu-item")[1]
    contents = s.node(s.one("explorer-menu-popover"), "contents")
    label = s.label(item)
    padding, margin = c.spec.sides("MenuFlyoutItemThemePaddingNarrow"), c.spec.sides("MenuFlyoutItemMargin")
    icon = s.node(item, "image")
    c.size("menu item padding", icon.x - item.x, padding[3])
    c.size("menu item's icon", icon.w, MENU_ICON)
    thickness = c.spec.sides("MenuFlyoutItemPlaceholderThemeThickness")[3]
    c.size("menu item's text after its icon", label.x - icon.x, thickness)
    items = s.many("explorer-menu-item")
    bare = [s.label(b).data["text"] for b in items if empty(c, s.node(b, "image"))]
    c.equal("items with no icon", bare, [])
    c.size("menu item padding above", label.y - item.y, padding[0])
    c.size("menu item padding below", item.bottom - label.bottom, padding[2])
    c.size("menu item margin", item.x - contents.x, margin[3])
    c.size("menu items' spacing", item.y - s.many("explorer-menu-item")[0].bottom, margin[0] + margin[2])
    c.font("menu item", label, "ControlContentThemeFontSize")
    c.text("menu item", label, "MenuFlyoutItemForeground")
    first = s.one("explorer-menu-primary")
    c.size("menu padding above the primary row", first.y - contents.y, PRESENTER_PADDING + PRIMARY_ROW_MARGIN)
    keys_said = [b.data["text"] for b in s.many("explorer-menu-keys")]
    c.equal("menu keys (Files' HotKey)", keys_said, MENU_KEYS)
    line = s.one("explorer-menu-separator")
    c.px("menu separator", line.h, "MenuFlyoutSeparatorHeight")
    c.size("menu separator's width", line.w, contents.w, EXACT)
    keys = s.one("explorer-menu-keys")
    c.text("menu keys", keys, "MenuFlyoutItemKeyboardAcceleratorTextForeground")
    c.fill("menu", contents, (contents.w / 2, contents.h - 3), "AcrylicBackgroundFillColorDefaultBrush-TintColor")


def disabled_box(c: Check) -> None:
    """A check box that cannot be changed (CheckBoxCheckBackgroundFillCheckedDisabled), as the Recycle Bin's is."""
    s = Screen(c.explorer)
    box = s.node(s.one("explorer-dialog"), "checkbutton")
    check = s.node(box, "check")
    c.equal("the box cannot be changed", box.data["sensitive"], False)
    c.fill(
        "a disabled, ticked box", check, (3, 3), "ContentDialogTopOverlay", "CheckBoxCheckBackgroundFillCheckedDisabled"
    )
    c.text("a disabled box's label", s.label(box), "CheckBoxForegroundCheckedDisabled")


def popups_in_place(explorer: Explorer) -> bool:
    """Whether every open menu and flyout is at its place, done moving and fading in (THEME-08)."""
    answer = explorer.request("menus")
    assert isinstance(answer, list)
    return all(isinstance(m, dict) and not m["opening"] for m in answer)


def status_center(c: Check) -> None:
    s = Screen(c.explorer)
    flyout, header = s.one("explorer-status-flyout"), s.one("explorer-status-header")
    title, clear = s.one("explorer-status-title"), s.one("explorer-status-clear")
    c.px("status center width", flyout.w, "status-center-width")
    padding, margin = c.spec.sides("status-center-header-padding"), c.spec.sides("status-center-title-margin")
    c.size("status center header padding", title.x - header.x, padding[3] + margin[3])
    c.size("status center header padding right", header.right - clear.right, padding[1])
    c.font("status center title", title, "status-center-title-size", "status-center-title-weight")
    c.px("clear button height", clear.h, "status-center-clear-height")
    c.font("clear button", s.label(clear), "status-center-clear-size")
    c.size("clear button padding", s.label(clear).x - clear.x, c.spec.sides("status-center-clear-padding")[3])
    card, words = s.one("explorer-job"), s.one("explorer-job-header")
    state = s.one("explorer-job-state")
    listed = c.spec.sides("status-center-list-padding")
    c.size("card margin", card.x - flyout.x, listed[3])
    c.size("card padding", state.x - card.x, c.spec.sides("status-center-card-padding")[3])
    c.size("card padding above", state.y - card.y, c.spec.sides("status-center-card-padding")[0])
    c.px("state icon", state.w, "status-center-state-size")
    c.size("header beside the state icon", words.x - state.right, c.spec.sides("status-center-header-margin")[3])
    c.font("card header", words, "status-center-header-size")
    c.px("a finished card's Clear", s.one("explorer-job-action").w, "status-center-action-size")
    acrylic = "AcrylicBackgroundFillColorDefaultBrush-TintColor"
    c.fill("card", card, (-30, 4), acrylic, "status-center-card-background")


def delete_dialog(c: Check) -> None:
    s = Screen(c.explorer)
    window = "Delete item"
    top, title = s.one("explorer-dialog-top", window=window), s.one("explorer-dialog-title", window=window)
    padding = c.spec.sides("ContentDialogPadding")
    c.size("dialog padding", title.x - top.x, padding[3])
    c.size("dialog padding above", title.y - top.y, padding[0])
    c.font("dialog title", title, "SubtitleTextBlockFontSize", "sidebar-section-label-weight")
    c.text("dialog title", title, "ContentDialogForeground")
    body = s.one("explorer-dialog-body", window=window)
    c.size("title margin", body.y - title.bottom, c.spec.sides("ContentDialogTitleMargin")[2])
    buttons = s.one("explorer-dialog-buttons", window=window)
    pair = [b for b in s.many("text-button", window) if b.data["node"] == "button"]
    c.size("buttons' padding", pair[0].x - buttons.x, padding[3])
    c.size("buttons' spacing", pair[1].x - pair[0].right, c.spec.px("ContentDialogButtonSpacing"))
    c.size("buttons share the width", pair[0].w, pair[1].w)
    edge = c.spec.sides("ButtonBorderThemeThickness")
    inner = s.label(pair[0])
    c.size("button padding above", inner.y - pair[0].y, c.spec.sides("ButtonPadding")[0] + edge[0])
    c.size("button padding below", pair[0].bottom - inner.bottom, c.spec.sides("ButtonPadding")[2] + edge[2])
    check = next(b for b in s.boxes if b.data["node"] == "check" and b.data["window"] == window)
    c.px("check box", check.w, "CheckBoxSize")
    c.px("check box height", check.h, "CheckBoxSize")
    c.px("check box row", next(b for b in s.boxes if b.data["node"] == "checkbutton").h, "CheckBoxHeight")
    c.fill("dialog", top, (6, 6), "ContentDialogBackground", "ContentDialogTopOverlay")
    c.fill("dialog buttons", buttons, (6, -6), "ContentDialogBackground")
    c.fill("dialog button", pair[0], (6, 6), "ContentDialogBackground", "ButtonBackground")


def properties(c: Check) -> None:
    s = Screen(c.explorer)
    window = "Properties"
    page, card = s.one("explorer-properties-page", window=window), s.one("explorer-properties-card", window=window)
    details = s.one("explorer-properties-expander", window=window)
    padding = c.spec.sides("properties-page-padding")
    c.size("page padding", card.x - page.x, padding[3])
    c.size("cards' spacing", details.y - card.bottom, c.spec.px("properties-page-spacing"))
    inside = c.spec.sides("properties-card-padding")
    box = s.one("explorer-properties-icon-box", window=window)
    c.size("card padding", box.x - card.x, inside[3])
    c.px("icon box", box.w, "properties-icon-box-size")
    c.px("icon", s.node(box, "image").w, "properties-icon-size")
    # the name box is in the second column: the first is at least 100 wide (the icon's box is 56)
    column = c.spec.px("properties-name-min-width") + c.spec.px("properties-card-column-spacing")
    c.size("name column", s.node(card, "entry").x - box.x, column)
    names = s.many("explorer-property-name", window)
    c.font("name", names[0], "properties-name-size", "properties-name-weight")
    c.text("name", names[0], "properties-name-foreground")
    above, below = s.many("explorer-property-value", window)[2:4]
    margin = c.spec.sides("properties-name-margin")
    gap = c.spec.px("properties-card-row-spacing") + margin[0] + margin[2]
    c.size("rows' spacing", below.y - above.bottom, gap, TEXT_TOLERANCE)
    footer = s.one("explorer-properties-footer", window=window)
    c.px("footer", footer.h, "properties-footer-height")
    save = s.node(footer, "button")
    c.px("Save", save.w, "properties-button-width")


def address(c: Check) -> None:
    s = Screen(c.explorer)
    omnibar = s.one("explorer-omnibar")
    c.px("omnibar height, editing", omnibar.h, "omnibar-height")
    entry = s.node(omnibar, "entry")
    low, high = c.spec.px("omnibar-mode-height"), c.spec.px("omnibar-height")
    c.size("entry fits the bar", entry.h, low, high - low)
    c.text("address", entry, "omnibar-foreground")


def hovered(c: Check, what: str, box: Box, at: tuple[float, float], *fills: str) -> None:
    """The fill of ``box`` under the pointer."""
    left, top = origin(c.explorer, box.data["window"])
    c.explorer.shell.pointer(left + box.x + box.w / 2, top + box.y + box.h / 2)
    wrong = list(c.wrong)

    def matches() -> bool:
        c.wrong = list(wrong)
        c.fill(what, box, at, *fills)
        return c.wrong == wrong

    c.explorer.wait(matches, 3.0)


def hovers(c: Check) -> None:
    s = Screen(c.explorer)
    nav = "nav-bar-background"
    hovered(c, "nav button, pointer over", s.many("explorer-nav-button")[0], (4, 4), nav, "nav-button-background-hover")
    over = (VIEW, "toolbar-background", "toolbar-button-background-hover")
    hovered(c, "toolbar button, pointer over", s.one("explorer-appbar"), (4, 8), *over)
    rows = [b for b in s.boxes if b.data["node"] == "row"]
    hovered(c, "sidebar item, pointer over", rows[2], (-8, 6), *PANE, "sidebar-item-background-hover")


def conflict_dialog(c: Check) -> None:
    """FilesystemOperationDialog.xaml: the words at the left, the 200 wide ComboBoxes at the right, nothing touching."""
    s = Screen(c.explorer)
    line, every = s.one("explorer-conflict"), s.one("explorer-conflict-all")
    edges: list[float] = []
    for what, box in (("a clash", line), ("all clashes", every)):
        choice = next(b for b in s.boxes if b.data["node"] == "dropdown" and b.inside(box))
        labels = [b for b in s.boxes if b.data["node"] == "label" and b.inside(box) and not b.inside(choice)]
        c.size(f"choice for {what}: width", choice.w, CHOICE_WIDTH)
        c.size(f"choice for {what}: at the right", choice.right, box.right)
        edges.append(choice.right)
        c.equal(
            f"words for {what} end before the choice", [b.data["text"] for b in labels if b.right > choice.x - GAP], []
        )
    c.size("the choices' right edges line up", edges[0], edges[1])
    title = s.label(s.node(s.one("explorer-details"), "header"), "Name")
    c.text("header of a window that is not active", title, "TextFillColorTertiaryBrush")
    button = next(b for b in s.boxes if b.data["node"] == "button" and b.inside(line))
    edge = c.spec.over("ContentDialogTopOverlay")
    c.fill("a ComboBox's fill", button, (6, button.h / 2), "ContentDialogTopOverlay", "ButtonBackground")
    left, top = origin(c.explorer, button.data["window"])
    at = (round((left + button.x + button.w / 2) * c.scale), round((top + button.bottom) * c.scale) - 1)
    below = c.explorer.shell.screen().at(*at)
    c.equal("a ComboBox's edge can be seen", sum(abs(a - b) for a, b in zip(below, edge, strict=True)) >= SEEN, True)


def _solid_wallpaper(home: Path) -> None:
    """Keep Mica Alt on its solid fallback regardless of installed system wallpapers."""
    cfg = home / ".config" / "neodesk" / "config.toml"
    cfg.parent.mkdir(parents=True, exist_ok=True)
    cfg.write_text('[wallpaper]\nmode = "colour"\n', encoding="utf-8")


@pytest.mark.parametrize("theme", THEMES)
@pytest.mark.parametrize("scale", SCALES)
def test_core_surfaces_match_the_look_spec(tmp_path: Path, scale: int, theme: str) -> None:
    config = f"output HEADLESS-1 resolution {1280 * scale}x{800 * scale} scale {scale}\n"
    with running(tmp_path, sway_config=config, prepare=_solid_wallpaper) as explorer:
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Home", "list item"))
        explorer.shell.pointer(1270, 790)  # out of the way: nothing is hovered
        if theme == "light":
            explorer.key("t", "ctrl-alt")  # Ctrl+Alt+T: the other palette (THEME-02)
        c = Check(explorer, Spec(theme), scale)
        assert explorer.wait(lambda: _themed(explorer, theme)), "the palette is shown"
        for surface in (tab_bar, sidebar, home):  # Home has no command toolbar (MainPageViewModel.ShowToolbar)
            surface(c)
        navigation_bar(c, crumbs=True)
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        toolbar(c)  # a folder's, nothing selected
        select(explorer, "notes")
        navigation_bar(c, crumbs=True)
        details(c)
        hovers(c)
        explorer.shell.pointer(1270, 790)
        tooltip(c)
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: any("explorer-grid-tile" in b["classes"] for b in explorer.boxes()))
        grid(c)
        grid_selection(c)
        explorer.key("1", "ctrl-shift")
        assert explorer.wait(lambda: any("explorer-details" in b["classes"] for b in explorer.boxes()))
        explorer.key("l", "ctrl")
        assert explorer.wait(explorer.address_bar_has_keys)
        address(c)
        explorer.key("Escape")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))
        menu(c)
        explorer.key("Escape")
        assert explorer.wait(lambda: not any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))
        menu_by_pointer(c)
        explorer.key("Escape")
        assert explorer.wait(lambda: not any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))
        # a finished job in the status center: a copy
        explorer.key("c", "ctrl")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.key("v", "ctrl")
        assert explorer.wait((explorer.home / "Music" / "notes.md").exists)
        press(explorer, next(b for b in Screen(explorer).many("explorer-nav-button") if b.data["node"] == "menubutton"))
        assert explorer.wait(lambda: any("finished" in b["classes"] for b in explorer.boxes()))
        assert explorer.wait(lambda: popups_in_place(explorer)), "the status center's opening never ended"
        status_center(c)
        not_ringed(
            c,
            "Clear completed",
            Screen(explorer).one("explorer-status-clear"),
            "ButtonBackground",
            "AcrylicBackgroundFillColorDefaultBrush-TintColor",
        )
        explorer.key("Escape")
        explorer.key("v", "ctrl")  # once more: a clash
        assert explorer.wait(lambda: "Conflicting file name" in explorer.titles())
        conflict_dialog(c)
        explorer.key("Escape")
        assert explorer.wait(lambda: "Conflicting file name" not in explorer.titles())
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("Return", "alt")
        assert explorer.wait(lambda: "Properties" in explorer.titles())
        properties(c)
        explorer.key("Escape")
        assert explorer.wait(lambda: explorer.titles() == ["Documents - File Explorer"])
        select(explorer, "notes")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles())
        delete_dialog(c)
        assert not c.wrong, f"{len(c.wrong)} of {c.count} differ from the spec:\n" + "\n".join(c.wrong)


def _themed(explorer: Explorer, theme: str) -> bool:
    return any(f"fluent-{theme}" in b["classes"] for b in explorer.boxes())


def with_icons(themes: Path, data: Path) -> None:
    """Put the file icon theme, found in ``themes``, where this session's programs find icon themes."""
    (data / "icons").mkdir(parents=True, exist_ok=True)
    for name in (FILE_ICONS, f"{FILE_ICONS}-dark"):
        (data / "icons" / name).symlink_to(themes / name)


def without_icons(folder: Path) -> str:
    """The system's data in ``folder``, but for the file icon theme, which this machine may have installed."""
    (folder / "icons").mkdir(parents=True)
    for entry in Path(explorer_driver.SYSTEM_DATA).iterdir():
        if entry.name != "icons":
            (folder / entry.name).symlink_to(entry)
            continue
        for theme in entry.iterdir():
            if theme.name not in (FILE_ICONS, f"{FILE_ICONS}-dark"):
                (folder / "icons" / theme.name).symlink_to(theme)
    return str(folder)


def windows_like(home: Path, *, named: bool = True) -> None:
    """A user's folders and a file of each kind, as any home has them (``named``: in ``user-dirs.dirs`` too)."""
    bookmarks = home / ".config" / "gtk-3.0" / "bookmarks"
    bookmarks.parent.mkdir(parents=True, exist_ok=True)
    dirs = {
        "DOCUMENTS": "Documents",
        "DOWNLOAD": "Downloads",
        "MUSIC": "Music",
        "PICTURES": "Pictures",
        "VIDEOS": "Videos",
    }
    dirs |= {"DESKTOP": "Desktop"}
    lines = [f'XDG_{key}_DIR="$HOME/{name}"' for key, name in dirs.items()]
    if named:
        (home / ".config" / "user-dirs.dirs").write_text("\n".join(lines) + "\n", encoding="utf-8")
    for name in dirs.values():
        (home / name).mkdir(exist_ok=True)
    bookmarks.write_text("".join(f"{(home / name).as_uri()}\n" for name in dirs.values()), encoding="utf-8")
    folder = home / "Documents" / "kinds"
    folder.mkdir(exist_ok=True)
    (folder / "folder").mkdir(exist_ok=True)
    for name in KINDS:
        (folder / name).write_bytes(b"x")


def plain_theme(data: Path, name: str, colours: dict[str, str]) -> None:
    """An icon theme whose icons are squares of one colour."""
    folder = data / "icons" / name
    (folder / "all").mkdir(parents=True)
    index = f"[Icon Theme]\nName={name}\nInherits=hicolor\nDirectories=all\n\n[all]\nSize=64\nMinSize=8\nMaxSize=512\n"
    (folder / "index.theme").write_text(index + "Type=Scalable\n", encoding="utf-8")
    for icon, colour in colours.items():
        square = f'<rect width="64" height="64" fill="{colour}"/>'
        square = f'<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">{square}</svg>'
        (folder / "all" / f"{icon}.svg").write_text(square, encoding="utf-8")


@pytest.mark.parametrize("installed", [True, False], ids=["installed", "not installed"])
def test_files_and_folders_have_the_windows_like_icons(tmp_path: Path, installed: bool) -> None:  # noqa: FBT001
    """Q6: in both palettes, in this process only; without the theme they are the desktop's, and the log says so."""
    data = tmp_path / "data"
    desktop = {"folder": "#0000ff", "text-x-generic": "#0000ff", "drive-harddisk": "#0000ff", "texter": "#ff0000"}

    def prepare(home: Path) -> None:
        windows_like(home)
        (home / "Documents" / "only.txt").write_text("x", encoding="utf-8")
        plain_theme(data, "Desk", desktop)
        if installed:
            files = [name for name in desktop if name != "texter"]  # an app the file icon theme does not know
            files += [f"pan-{way}-symbolic" for way in ("up", "down", "start", "end")]  # not the theme's to draw
            plain_theme(data, FILE_ICONS, dict.fromkeys(files, "#00ff00") | {"folder-documents": "#00ffff"})
            plain_theme(data, f"{FILE_ICONS}-dark", dict.fromkeys(files, "#ff00ff") | {"folder-documents": "#ffff00"})
        (home / ".config" / "gtk-4.0").mkdir(parents=True)
        settings = home / ".config" / "gtk-4.0" / "settings.ini"
        settings.write_text("[Settings]\ngtk-icon-theme-name=Desk\n", encoding="utf-8")

    def middle(explorer: Explorer, text: str, *holder: str) -> Rgb:
        """The colour in the middle of the icon of what is called ``text``."""
        s = Screen(explorer)
        held = (b for cls in holder for b in s.many(cls))
        icon = next(s.node(b, "image") for b in held if any(n.data["text"] == text for n in s.below(b)))
        left, top = origin(explorer, icon.data["window"])
        return explorer.shell.screen().at(round(left + icon.x + icon.w / 2), round(top + icon.y + icon.h / 2))

    app = "[Desktop Entry]\nType=Application\nName=Texter\nExec=/usr/bin/true %f\nIcon=texter\nMimeType=text/plain;\n"
    listed = "[Added Associations]\ntext/plain=texter.desktop;\n"
    found_in = f"{data}{os.pathsep}{without_icons(tmp_path / 'system')}"
    apps = {"texter.desktop": app, "mimeapps.list": listed}
    with running(tmp_path, prepare=prepare, apps=apps, extra_env={"XDG_DATA_DIRS": found_in}) as explorer:
        explorer.go(explorer.home)
        wait_title(explorer, "home")
        assert explorer.wait(lambda: row(explorer, "Documents") is not None)
        explorer.shell.pointer(1270, 790)
        blue, green, magenta = (0, 0, 255), (0, 255, 0), (255, 0, 255)
        for theme, plain, documents in (("dark", magenta, (255, 255, 0)), ("light", green, (0, 255, 255))):
            if theme == "light":
                explorer.key("t", "ctrl-alt")
            assert explorer.wait(lambda theme=theme: _themed(explorer, theme))  # type: ignore[misc]
            wanted = plain if installed else blue
            found = middle(explorer, "Local Disk (C:)", "explorer-sidebar-item")
            assert found == wanted, f"a drive's icon is {found} ({theme})"
            found = middle(explorer, "home", "explorer-tab-content")
            assert found == wanted, f"a folder's icon is {found} ({theme})"
            found = middle(explorer, "Documents", "explorer-sidebar-item")
            assert found == (documents if installed else blue), f"Documents' icon is {found} ({theme})"
        s = Screen(explorer)
        chevrons = [s.one("explorer-sidebar-chevron")]
        chevrons += [b for b in s.boxes if b.data["node"] == "sort-indicator" and b.w > 0]
        full = [b.data["node"] for b in chevrons if drawn(explorer, b) > CHEVRON]
        explorer.go("Home")
        wait_title(explorer, "Home")
        time.sleep(SCROLL_ENDS_S)
        expanders = [b for b in Screen(explorer).boxes if b.data["node"] == "expander"]
        assert expanders, "Home's sections fold"
        full += [b.data["node"] for b in expanders if drawn(explorer, b) > CHEVRON]
        assert not full, f"the icon theme's own arrows: {full}"
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "only")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))
        explorer.key("Down")  # from the primary row to Open
        explorer.key("Down")
        explorer.key("Right")
        assert explorer.wait(lambda: explorer.has("Texter"))
        time.sleep(SCROLL_ENDS_S)
        screen = explorer.shell.screen()  # a submenu's boxes are in its menu's coordinates: look for the colour
        red = sum(screen.at(x, y) == (255, 0, 0) for x in range(screen.width) for y in range(screen.height))
        assert red >= MENU_ICON**2 / 2, f"the icon of an app to open with is the desktop's: {red} red pixels"
        said = f"the icon theme {FILE_ICONS} is not installed" in explorer.shell.output()
        assert said != installed, "the log says when it is not"
        settings = (explorer.home / ".config" / "gtk-4.0" / "settings.ini").read_text(encoding="utf-8")
        assert "gtk-icon-theme-name=Desk\n" in settings, "the desktop's choice is as it was"


SPECIAL_ICONS = {  # each of a user's own folders and its icon (icons.rs), as Windows gives each its own
    "Desktop": "user-desktop",
    "Documents": "folder-documents",
    "Downloads": "folder-download",
    "Music": "folder-music",
    "Pictures": "folder-pictures",
    "Videos": "folder-videos",
}


def test_a_home_that_never_named_its_folders_still_has_their_icons(tmp_path: Path) -> None:
    """With no ``user-dirs.dirs`` (the owner's home), Documents, Downloads and the others have their own icons."""
    data = tmp_path / "data"
    colours = {icon: f"#{index * 40:02x}{255 - index * 40:02x}80" for index, icon in enumerate(SPECIAL_ICONS.values())}

    def prepare(home: Path) -> None:
        windows_like(home, named=False)
        plain_theme(data, f"{FILE_ICONS}-dark", {"folder": "#ff00ff"} | colours)

    found_in = f"{data}{os.pathsep}{without_icons(tmp_path / 'system')}"
    with running(tmp_path, prepare=prepare, extra_env={"XDG_DATA_DIRS": found_in}) as explorer:
        assert not (explorer.home / ".config" / "user-dirs.dirs").exists()
        assert explorer.wait(lambda: explorer.has("Downloads"))
        explorer.shell.pointer(1270, 790)
        s = Screen(explorer)
        screen = explorer.shell.screen()
        for name, icon in SPECIAL_ICONS.items():
            item = next(b for b in s.many("explorer-sidebar-item") if any(n.data["text"] == name for n in s.below(b)))
            image = s.node(item, "image")
            left, top = origin(explorer, image.data["window"])
            colour = screen.at(round(left + image.x + image.w / 2), round(top + image.y + image.h / 2))
            wanted = tuple(int(colours[icon][at : at + 2], 16) for at in (1, 3, 5))
            assert colour == wanted, f"{name}'s icon is {colour}, not {icon}'s {wanted}"


@pytest.mark.skipif(not (FILE_ICON_THEMES / FILE_ICONS).is_dir(), reason="the file icon theme is not installed")
@pytest.mark.parametrize("theme", THEMES)
def test_file_icons_are_the_large_drawings_at_every_size(tmp_path: Path, theme: str) -> None:
    """Q6 (the owner, 2026-11-29): files and folders are drawn from the theme's largest drawings, at every size.

    Windows scales its large icons down, at the smallest Details size too; the theme's simplified 16, 22 or 24 px
    drawings are never used.

    Windows' own colours (yellow folders, white pages) stay as they are on the light palette (the owner's choice).
    """

    def chosen(home: Path) -> None:
        with_icons(FILE_ICON_THEMES, tmp_path / "data")
        windows_like(home)

    with running(tmp_path, prepare=chosen) as explorer:
        wait_title(explorer, "Home")
        if theme == "light":
            explorer.key("t", "ctrl-alt")
        assert explorer.wait(lambda: _themed(explorer, theme))
        explorer.go(explorer.home / "Documents" / "kinds")
        wait_title(explorer, "kinds")
        explorer.key("Escape")
        for size in ("1", "minus"):  # Files' default Details size, then its smallest
            if size == "minus":
                for _ in range(DETAILS_STEPS):
                    explorer.key("-", "ctrl")
            assert explorer.wait(lambda: len(drawings(explorer)) > len(KINDS) // 2), drawings(explorer)
            shown = drawings(explorer)
            theme_folder = FILE_ICONS if theme == "light" else f"{FILE_ICONS}-dark"
            small = [f"{name}: {path}" for name, (path, _) in shown.items() if Path(path).parent.name != "scalable"]
            assert not small, "simplified small drawings:\n" + "\n".join(small)
            others = [f"{name}: {path}" for name, (path, _) in shown.items() if f"/{theme_folder}/" not in path]
            assert not others, f"not {theme_folder}'s:\n" + "\n".join(others)
            if shots := os.environ.get("NEODESK_SHOTS"):
                explorer.shell.save_screen(Path(shots) / f"large-icons-{size}-{theme}.png")
        assert {px for _, px in drawings(explorer).values()} == {SMALLEST_DETAILS_ICON}, "drawn at the row's size"


def drawings(explorer: Explorer) -> dict[str, tuple[str, int]]:
    """The list's items' drawings: each item's picture's file and the size it is drawn at."""
    screen = Screen(explorer)
    found = {}
    for cell in screen.many("explorer-name-cell"):
        name = next((b.data["text"] for b in screen.below(cell) if b.data["text"]), "")
        picture = screen.node(cell, "image").data
        if name and picture.get("icon_file"):
            found[name] = (str(picture["icon_file"]), int(picture["icon_px"]))
    return found


@pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])
@pytest.mark.parametrize("key", ["Menu", "Shift+F10"])
def test_a_menu_from_the_keyboard_is_at_the_item(tmp_path: Path, key: str, layout: str) -> None:
    """Below the selected item (above it where there is no room), which is scrolled into view, all of it on screen."""

    def many(home: Path) -> None:
        (home / "Documents" / "many").mkdir(parents=True, exist_ok=True)
        for i in range(90):
            (home / "Documents" / "many" / f"item-{i:02}.txt").write_text("x", encoding="utf-8")

    def menu_shown() -> bool:
        return any("explorer-menu-item" in b["classes"] for b in explorer.boxes())

    with running(tmp_path, prepare=many) as explorer:
        explorer.go(explorer.home / "Documents" / "many")
        wait_title(explorer, "many")
        explorer.key(layout, "ctrl-shift")
        shape = "explorer-details" if layout == "1" else "explorer-grid-tile"
        assert explorer.wait(lambda: any(shape in b["classes"] for b in explorer.boxes()))
        for name, scrolled in (("item-03", False), ("item-60", False), ("item-60", True)):
            if scrolled:
                explorer.shell.pointer(800, 500)
                explorer.shell.scroll(-60)
                assert explorer.wait(lambda: row(explorer, "item-00") is not None)
                time.sleep(SCROLL_ENDS_S)
            else:
                select(explorer, name)
            if key == "Menu":
                explorer.key("Menu")
            else:
                explorer.key("F10", "shift")
            assert explorer.wait(menu_shown)
            s = Screen(explorer)
            shown = s.node(s.one("explorer-menu-popover"), "contents")
            labels = [b for b in s.boxes if b.data["text"] == f"{name}.txt" and b.data["node"] == "label"]
            assert labels, f"{name} is not in view, scrolled {scrolled}"
            label = labels[0]
            item = next(b for b in s.boxes if b.data["node"] in {"row", "child"} and label.inside(b))
            apart = max(shown.y - item.bottom, item.y - shown.bottom)
            screen = explorer.shell.screen()
            fits = item.bottom + shown.h <= screen.height
            case = f"({name}, scrolled {scrolled})"
            assert apart <= MENU_GAP, f"the menu is not at the item: {apart:g} apart {case}"
            assert apart >= -MENU_GAP or not fits, f"the menu is over the item, not below it {case}"
            assert item.x - MENU_GAP <= shown.x <= item.right, f"the menu is beside the item {case}"
            assert shown.y >= 0, "all of it is on screen"
            assert shown.right <= screen.width, "all of it is on screen"
            assert shown.bottom <= screen.height, "all of it is on screen"
            explorer.key("Escape")
            assert explorer.wait(lambda: not menu_shown())


@pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])
def test_keys_typed_as_a_menu_closes_reach_the_items(tmp_path: Path, layout: str) -> None:
    """The keyboard is back on the item the moment the menu goes, not a frame later: a name typed at once is jumped to.

    GTK's popdown gives the keyboard to what the menu hangs from (the items' scrolled area) just after ``closed``; given
    back from an idle callback, keys typed before it ran went to the scrolled area, and the selection was lost.
    """

    def many(home: Path) -> None:
        (home / "Documents" / "many").mkdir(parents=True, exist_ok=True)
        for i in range(90):
            (home / "Documents" / "many" / f"item-{i:02}.txt").write_text("x", encoding="utf-8")

    def menu_shown() -> bool:
        return any("explorer-menu-item" in b["classes"] for b in explorer.boxes())

    with running(tmp_path, prepare=many) as explorer:
        explorer.go(explorer.home / "Documents" / "many")
        wait_title(explorer, "many")
        explorer.key(layout, "ctrl-shift")
        shape = "explorer-details" if layout == "1" else "explorer-grid-tile"
        assert explorer.wait(lambda: any(shape in b["classes"] for b in explorer.boxes()))
        select(explorer, "item-03")
        explorer.key("Menu")
        assert explorer.wait(menu_shown)
        explorer.key("Escape")
        explorer.type("item-60")  # at once

        def chosen() -> set[str]:  # a row of Details is selected with its cells
            return {r.split()[0] for r in explorer.selected_rows() if r.startswith("item-")}

        assert explorer.wait(lambda: chosen() == {"item-60.txt"}), explorer.selected_rows()
        assert explorer.wait(lambda: focused(explorer)[1].startswith("item-60.txt")), (
            f"the keyboard is on {focused(explorer)}"
        )


def test_a_name_is_never_shown_with_a_hyphen_it_does_not_have(tmp_path: Path) -> None:
    def long(home: Path) -> None:
        (home / "Documents" / LONG_NAME).mkdir(parents=True)

    with running(tmp_path, prepare=long) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key("4", "ctrl-shift")
        explorer.key("Escape")
        assert explorer.wait(lambda: any("explorer-grid-tile" in b["classes"] for b in explorer.boxes()))
        explorer.shell.pointer(1270, 790)
        label = next(b for b in Screen(explorer).boxes if b.data["text"] == LONG_NAME)
        left, top = origin(explorer, label.data["window"])
        screen = explorer.shell.screen()
        back = screen.at(round(left + label.x), round(top + label.y))
        longest = drawn = 0
        for y in range(round(top + label.y), round(top + label.bottom)):
            run = 0
            for x in range(round(left + label.x), round(left + label.right)):
                seen = sum(abs(a - b) for a, b in zip(screen.at(x, y), back, strict=True)) >= SEEN * 4
                run = run + 1 if seen else 0
                longest = max(longest, run)
                drawn += seen
        assert drawn, "the name is drawn"
        assert longest < HYPHEN_RUN, f"a stroke {longest} long, in a name of l's: a hyphen"


BLUE = 80  # how much bluer than red GTK's own focus ring (#3584e4, B-R=175) is; Slate's accent (#8a9db6) is B-R=44
RING_TOLERANCE = 24  # it is translucent: over an accent button it is a little of the accent
RING = 60  # pixels of a ring, at the least
MOST_STOPS = 45
STEP_SHOWN_S, TRIES = 0.25, 6


def ringed(explorer: Explorer, before: shell_driver.Screen, primary: Rgb) -> tuple[int, int, shell_driver.Screen]:
    """How many pixels changed to the focus ring's colour, and to a blue, since ``before``; and the screen now."""
    after = explorer.shell.screen()
    ring = blue = 0
    wide = after.width * 3
    for y in range(after.height):
        if after.pixels[y * wide : (y + 1) * wide] == before.pixels[y * wide : (y + 1) * wide]:
            continue
        for x in range(after.width):
            now = after.at(x, y)
            if now != before.at(x, y):
                ring += max(abs(p - q) for p, q in zip(now, primary, strict=True)) <= RING_TOLERANCE
                blue += now[2] - now[0] >= BLUE
    return ring, blue, after


def walked(explorer: Explorer, where: str, least: int, primary: Rgb, step: Callable[[], None]) -> list[str]:
    """Go round ``where``'s controls: what is wrong with how each shows that it has the keyboard."""
    wrong: list[str] = []
    seen: list[tuple[tuple[str, str], object]] = []
    before = explorer.shell.screen()
    for _ in range(MOST_STOPS):
        step()
        time.sleep(STEP_SHOWN_S)
        stop = focused(explorer)
        where_at = [n.get("extents") for n in explorer.shell.tree() if n["focused"] and n["showing"]][-1:]
        if (stop, where_at) in seen:
            break
        seen.append((stop, where_at))
        ring = blue = 0
        after = before
        for _ in range(TRIES):  # until it is drawn
            ring, blue, after = ringed(explorer, before, primary)
            if ring >= RING or blue >= RING:
                break
            time.sleep(STEP_SHOWN_S)
        before = after
        if blue >= RING:
            wrong.append(f"{where}: {stop} has a blue ring ({blue} pixels)")
        elif ring < RING and stop[0] not in {"text", "entry"}:  # a text box has its underline
            wrong.append(f"{where}: {stop} has no ring ({ring} pixels)")
    if len(seen) < least:
        wrong.append(f"{where}: only {seen} reached")
    return wrong


@pytest.mark.parametrize(("theme", "backwards"), [("dark", False), ("light", True)], ids=["Tab", "Shift+Tab"])
def test_every_control_shows_fluents_focus_visual(tmp_path: Path, theme: str, backwards: bool) -> None:  # noqa: FBT001
    """Each control Tab (or Shift+Tab) goes to is ringed in WinUI's focus colour, never GTK's blue."""
    wrong: list[str] = []
    with running(tmp_path, prepare=windows_like) as explorer:

        def walk(where: str, least: int) -> None:
            step = lambda: explorer.key("Tab", "shift" if backwards else "")  # noqa: E731
            wrong.extend(walked(explorer, where, least, Spec(theme).over("TextFillColorPrimaryBrush"), step))

        def dialog(title: str, least: int) -> None:
            assert explorer.wait(lambda: title in explorer.titles())
            time.sleep(SCROLL_ENDS_S)
            walk(title, least)
            explorer.key("Escape")
            assert explorer.wait(lambda: title not in explorer.titles())

        if theme == "light":
            explorer.key("t", "ctrl-alt")
        assert explorer.wait(lambda: _themed(explorer, theme))
        explorer.shell.pointer(1270, 790)
        explorer.go("Home")
        wait_title(explorer, "Home")
        walk("Home", 12)
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, "report")
        walk("a folder", 12)
        explorer.go(explorer.home / "Documents")
        select(explorer, "report")
        explorer.key("Delete")
        dialog("Delete item", 3)
        explorer.key("Return", "alt")
        dialog("Properties", 4)
        explorer.key("c", "ctrl")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.key("v", "ctrl")
        assert explorer.wait((explorer.home / "Music" / "report.txt").exists)
        explorer.key("v", "ctrl")
        dialog("Conflicting file name", 4)
    assert not wrong, "focus visuals:\n" + "\n".join(wrong)


@pytest.mark.parametrize("theme", THEMES)
def test_a_box_that_cannot_be_changed_looks_so(tmp_path: Path, theme: str) -> None:
    with tempfile.TemporaryDirectory(prefix="nd-no-bin-", dir="/dev/shm") as shm, running(tmp_path) as explorer:
        (Path(shm) / "place").mkdir()
        (Path(shm) / "place" / "draft.txt").write_text("x", encoding="utf-8")
        if theme == "light":
            explorer.key("t", "ctrl-alt")
        assert explorer.wait(lambda: _themed(explorer, theme))
        explorer.shell.pointer(1270, 790)
        explorer.go(Path(shm) / "place")
        wait_title(explorer, "place")
        select(explorer, "draft")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles())
        time.sleep(SCROLL_ENDS_S)
        c = Check(explorer, Spec(theme), 1)
        disabled_box(c)
        assert not c.wrong, "\n".join(c.wrong)


@pytest.mark.parametrize(("pins", "size"), [(1, (1280, 800)), (6, (1280, 800)), (30, (1280, 800)), (6, (900, 2000))])
def test_homes_cards_are_as_high_as_files_are(tmp_path: Path, pins: int, size: tuple[int, int]) -> None:
    """QuickAccessWidget.xaml and DrivesWidget.xaml: 72 high, whatever the page's height; a Favorite is one line."""

    def pinned(home: Path) -> None:
        bookmarks = home / ".config" / "gtk-3.0" / "bookmarks"
        bookmarks.parent.mkdir(parents=True)
        folders = [home / f"pin-{i:02}" for i in range(pins)]
        for folder in folders:
            folder.mkdir()
        bookmarks.write_text("".join(f"{folder.as_uri()}\n" for folder in folders), encoding="utf-8")
        favorites = home / ".local" / "share" / "neodesk" / "explorer" / "favorites"
        for place in (favorites, tmp_path / "data" / "neodesk" / "explorer" / "favorites"):
            place.parent.mkdir(parents=True, exist_ok=True)
            place.write_text((home / "Documents" / "report.txt").as_uri() + "\n", encoding="utf-8")

    config = f"output HEADLESS-1 resolution {size[0]}x{size[1]} scale 1\n"
    with running(tmp_path, prepare=pinned, sway_config=config) as explorer:
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Local Disk (C:)"))
        time.sleep(SCROLL_ENDS_S)
        s = Screen(explorer)
        quick = [
            b.h
            for b in s.many("explorer-card-button")
            if any("explorer-quick-card" in c.data["classes"] for c in s.below(b))
        ]
        drives = [
            b.h
            for b in s.many("explorer-card-button")
            if any("explorer-drive-card" in c.data["classes"] for c in s.below(b))
        ]
        favorites = [b.h for b in s.many("explorer-favorite-button")]
        assert len(quick) == pins
        assert drives, "a drive is shown"
        assert len(favorites) == 1, "the Favorite is shown"
        wrong = [h for h in quick + drives if abs(h - DRIVE_CARD[1]) > TEXT_TOLERANCE]
        assert not wrong, f"cards {sorted(set(wrong))} high, not {DRIVE_CARD[1]}"
        assert favorites[0] <= DRIVE_CARD[1], f"a Favorite {favorites[0]:g} high"


def test_a_waiting_ring_draws_nothing_but_its_track_and_badge(tmp_path: Path) -> None:
    """A copy waiting on its clash dialog is at 0 %: WinUI's ring shows no arc, where a dot was drawn at its top.

    While it runs the ring has its track (TasksOnging: SubtleFillColorSecondaryBrush): above the badge nothing differs
    from the background more than the track does at the ring's bottom, which no arc reaches at 0 %.
    """

    def clash(home: Path) -> None:
        (home / "Documents" / "dest").mkdir()
        (home / "Documents" / "dest" / "report.txt").write_text("already here\n", encoding="utf-8")

    with running(tmp_path, prepare=clash) as explorer:
        explorer.shell.pointer(1270, 790)
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "report")
        explorer.key("c", "ctrl")
        explorer.go(explorer.home / "Documents" / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        assert explorer.wait(lambda: "Conflicting file name" in explorer.titles())
        time.sleep(SCROLL_ENDS_S)
        s = Screen(explorer)
        ring = s.one("explorer-status-ring")
        badge = s.one("explorer-status-badge")
        left, top = origin(explorer, ring.data["window"])
        screen = explorer.shell.screen()
        back = screen.at(round(left + ring.x) - 1, round(top + ring.y) - 1)

        def differs(x: int, y: int) -> int:
            return sum(abs(a - b) for a, b in zip(screen.at(round(left) + x, round(top) + y), back, strict=True))

        bottom = (round(ring.x + ring.w / 2), round(ring.bottom - RING_STROKE / 2))
        tracked = max(differs(bottom[0], bottom[1] + dy) for dy in (-1, 0, 1))
        seen = [
            (x, y)
            for x in range(round(ring.x), round(ring.right))
            for y in range(round(ring.y), round(badge.y))
            if differs(x, y) >= tracked + SEEN
        ]
        assert not seen, f"the ring at 0 % draws {len(seen)} pixels above its badge past its track, from {seen[0]}"


def toolbar_button(s: Screen, name: str) -> Box:
    """The toolbar's menu button ``name``.

    New is found by its label; Selection and Sort, shown without theirs (Toolbar.xaml's LabelPosition="Collapsed"), by
    their place among the options' buttons (Selection, Sort, Layout).
    """
    buttons = [b for b in s.boxes if b.data["node"] == "menubutton" and not b.data["popup"]]
    if name == APPBAR_LABEL:
        return next(b for b in buttons if any(inner.data["text"] == name for inner in s.below(b)))
    options = [b for b in buttons if "explorer-appbar-options" in b.data["classes"]]
    return options[["Selection", "Sort", "Layout"].index(name)]


SHOTS_DIR = os.environ.get("NEODESK_SHOTS", "")


@pytest.mark.parametrize("theme", THEMES)
def test_new_s_menu_is_edge_aligned_left_and_the_others_centred(tmp_path: Path, theme: str) -> None:
    """TB-01: Files gives New's menu `FlyoutPlacementMode.BottomEdgeAlignedLeft` and the others `Bottom`.

    `Toolbar.xaml.cs` 233-235; WinUI puts a left-justified flyout's left on its button's (`FlyoutBase_partial.cpp`
    `TestAndCenterAlignWithinLimits`), a `Bottom` one centred on it. Seen live (2026-12-01): New's menu was centred.
    """

    def themed(home: Path) -> None:
        path = home / ".config" / "neodesk" / "config.toml"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f'[explorer]\ntheme = "{theme}"\n', encoding="utf-8")

    with running(tmp_path, prepare=themed) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        for name, edge in (("New", True), ("Selection", False), ("Sort", False)):
            assert explorer.act(name)
            assert explorer.wait(lambda: any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))
            s = Screen(explorer)
            menu = s.node(s.one("explorer-menu-popover"), "contents")
            button = toolbar_button(s, name)
            if SHOTS_DIR:
                explorer.shell.save_screen(Path(SHOTS_DIR) / f"tb01-{name.lower()}-{theme}.png")
            assert menu.y >= button.bottom - TEXT_TOLERANCE, f"{name}'s menu is below its button"
            centre_apart = (menu.x + menu.w / 2) - (button.x + button.w / 2)
            # WinUI and GTK both slide a menu back that would go past the screen's edge (Sort's, at the right)
            fits_centred = button.x + button.w / 2 + menu.w / 2 <= explorer.shell.screen().width
            if edge:
                assert abs(menu.x - button.x) <= TEXT_TOLERANCE, (
                    f"{name}'s menu starts at {menu.x:g}, its button at {button.x:g}: not BottomEdgeAlignedLeft"
                )
            elif fits_centred:
                assert abs(centre_apart) <= TEXT_TOLERANCE, f"{name}'s menu is {centre_apart:g} off its button's centre"
            else:
                assert menu.x < button.x - TEXT_TOLERANCE, f"{name}'s menu is not centred but left-aligned"
            explorer.key("Escape")
            assert explorer.wait(lambda: not any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))


def button_shown(explorer: Explorer, cls: str) -> bool:
    """Whether a button with the CSS class ``cls`` is shown (has a width)."""
    return any(b.w > 0 for b in Screen(explorer).many(cls))


NAV_MENU_ITEMS = 3  # Forward, Up, Refresh
SEE_MORE_SCREEN = (400, 800)  # a window too narrow for the command bar, the navigation buttons and the path


@pytest.mark.parametrize("theme", THEMES)
def test_each_see_more_opens_where_files_places_it(tmp_path: Path, theme: str) -> None:
    """The command bar's at the bar's right edge, the navigation buttons' left-aligned, the breadcrumbs' centred.

    `CommandBar_Partial.cpp` 2651-2706 aligns the overflow with the right edge of the `CommandBar`, which in Files ends
    at its "See more" (`Toolbar.xaml` 77-85, `HorizontalAlignment="Left"`); `NavigationToolbar.xaml` 150-176 gives the
    navigation buttons' `BottomEdgeAlignedLeft`; `BreadcrumbBar.xaml` 140-143 gives the breadcrumbs' `Bottom`.
    """
    deep = Path("Documents") / "one" / "two" / "three" / "four" / "five"

    def prepared(home: Path) -> None:
        path = home / ".config" / "neodesk" / "config.toml"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f'[explorer]\ntheme = "{theme}"\n', encoding="utf-8")
        (home / deep).mkdir(parents=True)

    with running(tmp_path, prepare=prepared) as explorer:
        explorer.shell.resize_screen(*SEE_MORE_SCREEN)
        explorer.go(explorer.home / deep)
        wait_title(explorer, "five")
        for cls, place in (
            ("explorer-appbar-more", "right"),
            ("explorer-nav-more", "left"),
            ("explorer-crumb-ellipsis", "centre"),
        ):
            assert explorer.wait(partial(button_shown, explorer, cls)), cls
            button = next(b for b in Screen(explorer).many(cls) if b.w > 0)
            left, top = origin(explorer, button.data["window"])
            explorer.shell.click(left + button.x + button.w / 2, top + button.y + button.h / 2)
            assert explorer.wait(lambda: any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))
            s = Screen(explorer)
            menu = s.node(s.one("explorer-menu-popover"), "contents")
            if SHOTS_DIR:
                explorer.shell.save_screen(Path(SHOTS_DIR) / f"see-more-{place}-{theme}.png")
            assert menu.y >= button.bottom - TEXT_TOLERANCE, f"{cls}'s menu is below its button"
            if place == "right":
                assert abs(menu.right - button.right) <= TEXT_TOLERANCE, (
                    f"See more's overflow ends at {menu.right:g}, its button at {button.right:g}: not the bar's edge"
                )
            elif place == "left":
                assert abs(menu.x - button.x) <= TEXT_TOLERANCE, (
                    f"the navigation buttons' menu starts at {menu.x:g}, its button at {button.x:g}"
                )
                # each item with its command's glyph (NavigationToolbar.xaml 159-172), the glyph of its button
                items = [b for b in s.boxes if "explorer-menu-item" in b.data["classes"] and b.data["popup"]]
                assert len(items) == NAV_MENU_ITEMS, items
                for item in items:
                    names = [i.data["icon_name"] or i.data["icon_names"] for i in s.below(item)]
                    assert any(names), f"a navigation menu item without its icon: {item.data}"
            else:
                # centred, unless that would go past the screen's edge: then slid back onto it, as WinUI and GTK do
                centre = button.x + button.w / 2
                if menu.w / 2 <= centre <= explorer.shell.screen().width - menu.w / 2:
                    apart = menu.x + menu.w / 2 - centre
                    assert abs(apart) <= TEXT_TOLERANCE, f"the breadcrumbs' menu is {apart:g} off centre"
                else:
                    assert menu.x >= -TEXT_TOLERANCE, f"the breadcrumbs' menu is slid onto the screen: {menu.x:g}"
            explorer.key("Escape")
            assert explorer.wait(lambda: not any("explorer-menu-item" in b["classes"] for b in explorer.boxes()))


SUBMENU_OVERLAP = 4  # CascadingMenuHelper::m_subMenuOverlapPixels (CascadingMenuHelper.h line 121)
# Right-clicks on the Documents folder's background (1280 by 800, the window filling it): its FastContextFlyout opens
# down from the first, so a submenu fits below its item, and slid against the right edge from the second, so a
# submenu has no room on the right. The click with no room below is worked out from what the first shows.
ROOM_BELOW, NO_ROOM_RIGHT = (700, 420), (1270, 420)
EDGE_ROOM = 2  # pixels left between the menu and the screen's bottom
CLICK_TRIES, CLICK_WAIT_S = 3, 5.0  # a right-click the compositor dropped is clicked again (see open_submenu)


def menu_item(s: Screen, text: str) -> Box:
    """The open menu's item whose own label is ``text`` (a submenu, under its item, comes after that label)."""
    for box in s.many("explorer-menu-item"):
        labels = [b.data["text"] for b in s.below(box) if b.data["text"] is not None]
        if labels[:1] == [text]:
            return box
    msg = f"no menu item {text!r} on screen"
    raise AssertionError(msg)


def open_submenu(explorer: Explorer, at: tuple[int, int], item: str) -> tuple[Screen, Box, Box, dict[str, Any]]:
    """Right-click the folder's background at ``at`` and open ``item``'s submenu.

    The screen, the item, the submenu's box and its opening (``slide``).
    """

    def menu_open() -> bool:
        answer = explorer.request("menus")
        return isinstance(answer, list) and bool(answer)

    # the click comes from the test's own pointer, another client than File Explorer: right after a menu closed, the
    # compositor may take it before it has the closed menu's surface gone (its grab ends with it), and drop it there
    for _ in range(CLICK_TRIES):
        explorer.shell.click(*at, button="right")
        if explorer.wait(menu_open, CLICK_WAIT_S):
            break
    assert menu_open(), f"no menu from a right-click at {at}"
    assert explorer.act(item, "menu item")
    settled: list[Screen] = []

    def shown() -> bool:
        s = Screen(explorer)
        inner = s.many("explorer-submenu")
        ready = bool(inner) and not inner[0].data["slide"]["opening"] and inner[0].data["slide"]["now"] == 0
        settled[:] = [s]
        return ready

    assert explorer.wait(shown), f"{item}'s submenu did not open"
    s = settled[0]
    popover = s.one("explorer-submenu")
    return s, menu_item(s, item), s.node(popover, "contents"), popover.data["slide"]


def close_menus(explorer: Explorer) -> None:
    """Escape until no menu is open (each Escape closes the innermost)."""

    def count() -> int:
        answer = explorer.request("menus")
        assert isinstance(answer, list)
        return len(answer)

    def fewer(before: int) -> bool:
        return count() < before

    for _ in range(3):
        before = count()
        if not before:
            return
        explorer.key("Escape")
        assert explorer.wait(partial(fewer, before)), "Escape did not close a menu"
    assert not count()


@pytest.mark.parametrize("theme", THEMES)
def test_a_submenu_opens_beside_its_item_as_winui_places_it(tmp_path: Path, theme: str) -> None:
    """A submenu where WinUI's ``CascadingMenuHelper`` puts it, and coming the way it opened.

    Beside its item, overlapping it by ``m_subMenuOverlapPixels`` (4) on the right (``CascadingMenuHelper.cpp`` 713-720)
    or, with no room there, on the left (1091-1111); its top level with the item's, or, with no room below, its bottom
    level with the item's, opening upward (1138-1174), so it comes from below (``isSubMenuDirectionUp``,
    ``MenuFlyoutSubItem_Partial.cpp`` 726-751). GTK alone centred it on its item.
    """

    def themed(home: Path) -> None:
        path = home / ".config" / "neodesk" / "config.toml"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f'[explorer]\ntheme = "{theme}"\n', encoding="utf-8")

    with running(tmp_path, prepare=themed) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        screen = explorer.shell.screen()
        # room below: on the right of its item, its top level with the item's, coming down
        s, item, inner, slide = open_submenu(explorer, ROOM_BELOW, "Layout")
        if SHOTS_DIR:
            explorer.shell.save_screen(Path(SHOTS_DIR) / f"submenu-down-{theme}.png")
        _, top = origin(explorer, item.data["window"])
        assert top + item.y + inner.h <= screen.height, "the scenario: Layout's submenu fits below its item"
        assert abs(inner.x - (item.right - SUBMENU_OVERLAP)) <= TEXT_TOLERANCE, (
            f"the submenu starts at {inner.x:g}, its item ends at {item.right:g}: not 4 pixels over it"
        )
        assert abs(inner.y - item.y) <= TEXT_TOLERANCE, f"the submenu's top {inner.y:g}, its item's {item.y:g}"
        assert slide["from"] is not None, slide
        assert slide["from"] < 0, f"level with its item, it comes down from above: {slide}"
        close_menus(explorer)
        # no room below: the menu opened down from a point low enough that Sort by's submenu does not fit below its
        # item (the menu's and the submenu's heights and the item's place in the menu as the first click showed them)
        s, item, inner, _ = open_submenu(explorer, ROOM_BELOW, "Sort by")
        menu = s.node(s.many("explorer-menu-popover")[0], "contents")
        _, top = origin(explorer, item.data["window"])
        below = round(screen.height - menu.h - (top + menu.y - ROOM_BELOW[1]) - EDGE_ROOM)
        assert below + (item.y - menu.y) + (top + menu.y - ROOM_BELOW[1]) + inner.h > screen.height, (
            "the scenario: a menu that fits below the point, and a submenu that does not fit below its item"
        )
        close_menus(explorer)
        s, item, inner, slide = open_submenu(explorer, (ROOM_BELOW[0], below), "Sort by")
        if SHOTS_DIR:
            explorer.shell.save_screen(Path(SHOTS_DIR) / f"submenu-up-{theme}.png")
        _, top = origin(explorer, item.data["window"])
        assert top + item.y + inner.h > screen.height, "the scenario: Sort by's submenu does not fit below its item"
        assert top + item.bottom >= inner.h, "the scenario: it fits above its item's bottom"
        assert abs(inner.x - (item.right - SUBMENU_OVERLAP)) <= TEXT_TOLERANCE, (
            f"the submenu starts at {inner.x:g}, its item ends at {item.right:g}"
        )
        assert abs(inner.bottom - item.bottom) <= TEXT_TOLERANCE, (
            f"the submenu's bottom {inner.bottom:g}, its item's {item.bottom:g}: not level"
        )
        assert slide["from"] is not None, slide
        assert slide["from"] > 0, f"opening upward, it comes up from below: {slide}"
        close_menus(explorer)
        # no room on the right: on the left of its item, 4 pixels over its left edge
        s, item, inner, slide = open_submenu(explorer, NO_ROOM_RIGHT, "Layout")
        if SHOTS_DIR:
            explorer.shell.save_screen(Path(SHOTS_DIR) / f"submenu-left-{theme}.png")
        left, _ = origin(explorer, item.data["window"])
        assert left + item.right + inner.w > screen.width, "the scenario: no room on the right"
        assert abs(inner.right - (item.x + SUBMENU_OVERLAP)) <= TEXT_TOLERANCE, (
            f"the submenu ends at {inner.right:g}, its item starts at {item.x:g}: not 4 pixels over it"
        )
        assert abs(inner.y - item.y) <= TEXT_TOLERANCE, f"the submenu's top {inner.y:g}, its item's {item.y:g}"
        close_menus(explorer)


# ── TB-06 and its kin: nothing of the desktop's GTK theme shows (THEME-01) ─────────────────────────────────────────

# The GTK widgets File Explorer shows whose parts a GTK theme draws: each must be drawn from Files' values alone.
THEMED = ("scale", "switch", "checkbutton", "entry", "spinbutton", "progressbar", "levelbar", "scrollbar", "dropdown")
LEAK_THEME = "NeoDeskLeakCheck"
# GTK's own default theme (what the owner's GTK 4 draws: their gtk-theme, RoseGold, has no gtk-4.0 part), then a rule
# giving every part of those widgets loud borders, fills, text, shadows and outlines, and the slider's parts their own
# sizes: whatever File Explorer leaves to a theme is drawn differently from GTK's own theme.
LEAK_CSS = (
    '@import url("resource:///org/gtk/libgtk/theme/Default/Default-light.css");\n'
    + ", ".join(f"{node}, {node} *" for node in THEMED)
    + " {\n  border: 3px solid #ff00ff;\n  background: #00ff00;\n  color: #ff0000;\n"
    "  box-shadow: 0 0 0 3px #0000ff;\n  outline: 3px solid #ffff00;\n  outline-offset: 0;\n}\n"
    "scale, scale * {\n  padding: 7px;\n  margin: 5px;\n  min-width: 9px;\n  min-height: 9px;\n"
    "  border-radius: 0;\n}\n"
)
ADWAITA_BLUE = (0x35, 0x84, 0xE4)  # GTK's own theme's $selected_bg_color: the highlight's border seen live
FIXED_TIME = 1768478400  # 2026-01-15: every date shown is the same in both runs
AROUND = 4  # pixels around a widget's box (its shadow and outline are drawn there)
NO_OVERLAY = "[Settings]\ngtk-overlay-scrolling=false\ngtk-cursor-blink=false\n"  # scroll bars always drawn, still
SETTLES_S = 0.6  # a flyout or page shown, its transitions ended


def leak_home(theme: str) -> Callable[[Path], None]:
    """Files whose dates never change, a folder long enough to scroll, the palette, and still scroll bars and carets."""

    def prepare(home: Path) -> None:
        many = home / "Documents" / "many"
        many.mkdir(parents=True, exist_ok=True)
        for i in range(60):
            (many / f"item-{i:02}.txt").write_text("x", encoding="utf-8")
        for path in [home, *home.rglob("*")]:
            os.utime(path, (FIXED_TIME, FIXED_TIME), follow_symlinks=False)
        config_file = home / ".config" / "neodesk" / "config.toml"
        config_file.parent.mkdir(parents=True, exist_ok=True)
        config_file.write_text(f'[explorer]\ntheme = "{theme}"\n\n[appearance]\nanimations = "off"\n', encoding="utf-8")
        settings = home / ".config" / "gtk-4.0" / "settings.ini"
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text(NO_OVERLAY, encoding="utf-8")

    return prepare


Picture = tuple[tuple[float, float], list[tuple[int, int, int]]]


def themed_widgets(explorer: Explorer, surface: str, found: dict[str, Picture], tag: str) -> None:
    """Keep the size and pixels of each themed widget on screen, by ``surface``, its node and its place."""
    time.sleep(SETTLES_S)
    s = Screen(explorer)
    picture = explorer.shell.screen()
    if SHOTS_DIR:
        explorer.shell.save_screen(Path(SHOTS_DIR) / f"tb06-{tag}-{surface}.png")
    origins: dict[str, tuple[int, int]] = {}
    counted: dict[str, int] = {}
    for box in s.boxes:
        node = box.data["node"]
        if node not in THEMED:
            continue
        window = box.data["window"]
        if window not in origins:
            origins[window] = origin(explorer, window)
        left, top = origins[window]
        x0, y0 = max(0, round(left + box.x) - AROUND), max(0, round(top + box.y) - AROUND)
        x1 = min(picture.width, round(left + box.right) + AROUND)
        y1 = min(picture.height, round(top + box.bottom) + AROUND)
        pixels = [picture.at(x, y) for y in range(y0, y1) for x in range(x0, x1)]
        index = counted.get(node, 0)
        counted[node] = index + 1
        found[f"{surface}: {node} {index}"] = ((box.w, box.h), pixels)


def page_shown(explorer: Explorer, page: str) -> bool:
    """Whether Settings shows ``page`` (its title as well as its sidebar item)."""
    return len(explorer.showing(page, "label")) > 1


def visit_themed_surfaces(explorer: Explorer, tag: str) -> dict[str, Picture]:
    """Every surface with themed widgets, as a user opens them.

    Home (the drives' level bars), a long folder, the Layout flyout, the address being typed, a file's Properties,
    the delete prompt (its check box), "Create a new item", and each page of Settings.
    """
    found: dict[str, Picture] = {}
    explorer.shell.pointer(1270, 790)  # out of the way, the same in both runs
    wait_title(explorer, "Home")
    assert explorer.wait(lambda: any(b["node"] == "levelbar" for b in explorer.boxes()))
    themed_widgets(explorer, "home", found, tag)
    explorer.go(explorer.home / "Documents" / "many")
    wait_title(explorer, "many")
    assert explorer.wait(lambda: row(explorer, "item-00.txt") is not None)
    themed_widgets(explorer, "folder", found, tag)
    assert explorer.act("Layout")
    assert explorer.wait(lambda: any("explorer-size-slider" in b["classes"] for b in explorer.boxes()))
    themed_widgets(explorer, "layout flyout", found, tag)
    explorer.key("Escape")
    assert explorer.wait(lambda: not any("explorer-size-slider" in b["classes"] for b in explorer.boxes()))
    explorer.key("l", "ctrl")
    assert explorer.wait(explorer.address_bar_has_keys)
    themed_widgets(explorer, "address", found, tag)
    explorer.key("Escape")
    select(explorer, "item-00")
    explorer.key("Return", "alt")
    assert explorer.wait(lambda: "Properties" in explorer.titles()), explorer.titles()
    themed_widgets(explorer, "properties", found, tag)
    explorer.shell.close_window()
    assert explorer.wait(lambda: "Properties" not in explorer.titles())
    explorer.key("Delete")
    assert explorer.wait(lambda: "Delete item" in explorer.titles()), explorer.titles()
    assert explorer.wait(lambda: any(b["node"] == "checkbutton" for b in explorer.boxes()))
    themed_widgets(explorer, "delete", found, tag)
    explorer.key("Escape")
    assert explorer.wait(lambda: "Delete item" not in explorer.titles())
    explorer.key("i", "ctrl-shift")
    assert explorer.wait(lambda: "Create a new item" in explorer.titles()), explorer.titles()
    themed_widgets(explorer, "new item", found, tag)
    explorer.key("Escape")
    assert explorer.wait(lambda: "Create a new item" not in explorer.titles())
    explorer.key(",", "ctrl")
    wait_title(explorer, "Settings")
    for page in ("General", "Appearance", "Layout", "Files & folders", "Advanced"):
        s = Screen(explorer)
        items = [b for b in s.many("explorer-sidebar-item") if any(n.data["text"] == page for n in s.below(b))]
        assert items, f"no Settings page {page!r}"
        left, top = origin(explorer, items[-1].data["window"])
        explorer.shell.click(left + items[-1].x + items[-1].w / 2, top + items[-1].y + items[-1].h / 2)
        assert explorer.wait(partial(page_shown, explorer, page)), f"{page} is not shown"
        explorer.shell.pointer(1270, 790)
        themed_widgets(explorer, f"settings {page}", found, tag)
    return found


@pytest.mark.parametrize("theme", THEMES)
def test_no_part_of_the_gtk_theme_shows(tmp_path: Path, theme: str) -> None:
    """TB-06, THEME-01: the themed widgets look the same under GTK's own theme and under one that styles them loudly.

    Every scale, switch, check box, entry, spin button, progress bar, level bar, scroll bar and drop-down shown.

    Seen live (2026-12-01): the Size slider's filled track had Adwaita's 2 px blue border (#3584e4) and the rest a light
    grey one, from GTK's theme (`_common.scss` `%scale_highlight`, `%scale_trough`); WinUI's Slider draws its track
    with no border (`Slider_themeresources.xaml`: `SliderBorderThemeThickness` 0, a 4 px `HorizontalTrackRect`).
    """
    runs: dict[str, dict[str, Picture]] = {}
    run_path = tmp_path / "run"  # the same folder for both, so every path shown is the same
    for name, extra in (("gtk", {}), ("loud", {"GTK_THEME": LEAK_THEME})):
        shutil.rmtree(run_path, ignore_errors=True)

        def with_theme(home: Path, run_path: Path = run_path) -> None:
            leak_home(theme)(home)
            css = run_path / "data" / "themes" / LEAK_THEME / "gtk-4.0" / "gtk.css"
            css.parent.mkdir(parents=True, exist_ok=True)
            css.write_text(LEAK_CSS, encoding="utf-8")

        with running(run_path, prepare=with_theme, extra_env=extra) as explorer:
            runs[name] = visit_themed_surfaces(explorer, f"{theme}-{name}")
    gtk, loud = runs["gtk"], runs["loud"]
    # what was seen live: GTK's own theme's highlight border, Adwaita's blue, around the track's filled part
    _, slider = gtk["layout flyout: scale 0"]
    blue = [p for p in slider if sum(abs(a - b) for a, b in zip(p, ADWAITA_BLUE, strict=True)) <= SEEN]
    assert not blue, f"the Size slider shows GTK's blue ({len(blue)} pixels)"
    assert any(key.startswith("layout flyout: scale") for key in gtk), sorted(gtk)
    leaks = [f"{key}: shown under one theme only (the layout moved)" for key in sorted(set(gtk) ^ set(loud))]
    for key, (size, pixels) in gtk.items():
        if key not in loud:
            continue
        loud_size, loud_pixels = loud[key]
        if size != loud_size:
            leaks.append(
                f"{key}: {size[0]:g}x{size[1]:g} under GTK's theme, {loud_size[0]:g}x{loud_size[1]:g} under another"
            )
            continue
        diff_loud = [
            b
            for a, b in zip(pixels, loud_pixels, strict=True)
            if sum(abs(p - q) for p, q in zip(a, b, strict=True)) > SEEN
        ]
        # Home's drive levelbar reflects live free space on /; a 1-2 px column shift between the two runs is not a
        # theme leak so long as none of the changed pixels take any of LEAK_CSS's neon colours.
        leak_colours = ((255, 0, 255), (0, 255, 0), (255, 0, 0), (0, 0, 255), (255, 255, 0))
        neon = any(
            sum(abs(p - q) for p, q in zip(px, colour, strict=True)) <= SEEN
            for px in diff_loud
            for colour in leak_colours
        )
        if diff_loud and not (key.startswith("home: levelbar ") and len(diff_loud) <= 6 and not neon):
            leaks.append(f"{key}: {len(diff_loud)} pixels differ")
    assert not leaks, "the GTK theme shows through:\n" + "\n".join(leaks)
