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
import re
import subprocess
from collections.abc import Callable
from dataclasses import dataclass, field
from itertools import pairwise
from pathlib import Path
from typing import Any

import pytest

from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, select, wait_title

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

STYLE = explorer_driver.ROOT / "crates" / "neodesk-explorer" / "src" / "style" / "fluent.css"
PALETTE = explorer_driver.ROOT / "crates" / "neodesk-explorer" / "icons" / "palette.css"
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

Rgb = tuple[int, int, int]


def tokens(theme: str) -> dict[str, str]:
    """``fluent.css``'s (and the icon palette's) custom properties for ``theme``."""
    found: dict[str, str] = {}
    for sheet in (STYLE, PALETTE):
        text = sheet.read_text(encoding="utf-8")
        block = text.split(f".fluent-{theme} {{", 1)[1].split("}", 1)[0]
        found |= dict(re.findall(r"--([A-Za-z0-9_-]+): ([^;]+);", block))
    return found


@dataclass
class Spec:
    """The spec's values for one theme."""

    theme: str
    table: dict[str, str] = field(init=False)

    def __post_init__(self) -> None:
        self.table = tokens(self.theme)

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

    def inside(self, outer: Box, match: Callable[[Box], bool]) -> Box:
        """The first widget below ``outer`` that matches."""
        start = self.boxes.index(outer)
        for box in self.boxes[start + 1 :]:
            if box.data["depth"] <= outer.data["depth"]:
                break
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
    c.size("tab strip margin", tab.y - bar.y, c.spec.sides("tabbar-strip-margin")[0])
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
        crumb, chevron = s.one("explorer-crumb"), s.one("explorer-crumb-chevron")
        name = s.label(crumb)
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
    c.size("toolbar padding", new.x - bar.x, border[3] + c.spec.sides("toolbar-commandbar-padding")[3])
    c.fill("toolbar", bar, (bar.w * 0.6, 4), "toolbar-background")


def sidebar(c: Check) -> None:
    s = Screen(c.explorer)
    pane, items = s.one("explorer-sidebar-pane"), s.one("explorer-sidebar")
    c.px("sidebar width", pane.w, "sidebar-width")
    margin = c.spec.sides("sidebar-items-margin")
    c.size("sidebar items' margin", items.x - pane.x, margin[3])
    c.size("sidebar padding", items.y - pane.y, c.spec.sides("sidebar-scroller-padding")[0])
    rows = [b for b in s.boxes if b.data["node"] == "row" and b.x < pane.right]
    pitch = c.spec.px("sidebar-item-height") + sum(c.spec.sides("sidebar-item-margin")[::2])
    for a, b in pairwise(rows):
        c.px("sidebar row height", a.h, "sidebar-item-height")
        c.size("sidebar rows' pitch", b.y - a.y, pitch)
    item = s.one("explorer-sidebar-item")
    icon, label = s.node(item, "image"), s.label(item)
    left = c.spec.sides("sidebar-item-padding")[3] + c.spec.sides("sidebar-item-icon-margin")[3]
    c.size("sidebar icon's place", icon.x - rows[0].x, left)
    c.px("sidebar icon", icon.w, "sidebar-item-icon-size")
    c.size("sidebar label's place", label.x - icon.right, c.spec.sides("sidebar-item-label-margin")[3])
    c.font("sidebar item", label, "BodyTextBlockFontSize")
    c.text("sidebar item", label, "TextFillColorPrimaryBrush")
    header = s.one("explorer-sidebar-header")
    weight = float(c.spec.value("sidebar-section-label-weight"))
    c.size("sidebar header weight", s.label(header).data["font_weight"], weight)
    c.size("sidebar header's place", s.label(header).x - header.x, c.spec.sides("sidebar-section-label-margin")[3])
    c.fill("backdrop", rows[0], (6, rows[0].h * 2 + 8))


def home(c: Check) -> None:
    s = Screen(c.explorer)
    item = s.one("explorer-sidebar-item")
    selected = next(b for b in s.boxes if b.data["node"] == "row" and b.data["selected"])
    c.text("selected sidebar item", s.label(item), "TextFillColorPrimaryBrush")
    c.fill("selected sidebar item", selected, (-6, selected.h / 2), "sidebar-item-background-selected")
    title = s.many("explorer-home-header")[-1]
    c.font("section", title, "home-header-size", "home-header-weight")
    c.text("section", title, "home-header-foreground")
    card, name = s.one("explorer-card-button"), s.one("explorer-drive-name")
    body, space = s.one("explorer-drive-card"), s.one("explorer-drive-space")
    icon, bar = s.node(body, "image"), s.one("explorer-drive-bar")
    c.size("drive card width", card.w, DRIVE_CARD[0])
    c.size("drive card height", card.h, DRIVE_CARD[1], TEXT_TOLERANCE)
    c.size("drive card padding", icon.x - card.x, c.spec.sides("home-drive-padding")[3])
    c.px("drive icon", icon.w, "home-drive-icon-size")
    c.size("drive card spacing", name.x - icon.right, c.spec.px("home-drive-spacing"))
    c.font("drive name", name, "home-drive-name-size", "home-drive-name-weight")
    c.font("drive space", space, "home-drive-space-size")
    c.text("drive name", name, "ButtonForeground")
    c.size("drive bar (WinUI ProgressBarMinHeight)", bar.h, 3)
    c.size("cards' margin", card.x - s.one("explorer-home").x, c.spec.sides("ExpanderContentPadding")[3])
    c.fill("drive card", card, (-10, 6), "home-card-background")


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
    c.size("header padding", title.x - header.x, c.spec.sides("details-header-padding")[3])
    cell = s.one("explorer-name-cell")
    icon, name = s.node(cell, "image"), s.label(cell)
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
    c.fill("selected row", chosen, (chosen.w * 0.45, 6), "SubtleFillColorSecondaryBrush")
    status = s.one("explorer-statusbar")
    c.px("status bar height", status.h, "statusbar-min-height")
    text = s.label(status)
    c.size("status bar padding", text.x - status.x, c.spec.sides("statusbar-padding")[3])
    c.font("status bar", text, "statusbar-text-size")
    c.text("status bar", text, "statusbar-text-foreground")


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


def menu(c: Check) -> None:
    s = Screen(c.explorer)
    item = s.many("explorer-menu-item")[1]
    contents = s.node(s.one("explorer-menu-popover"), "contents")
    label = s.label(item)
    padding, margin = c.spec.sides("MenuFlyoutItemThemePaddingNarrow"), c.spec.sides("MenuFlyoutItemMargin")
    c.size("menu item padding", label.x - item.x, padding[3])
    c.size("menu item padding above", label.y - item.y, padding[0])
    c.size("menu item padding below", item.bottom - label.bottom, padding[2])
    c.size("menu item margin", item.x - contents.x, margin[3])
    c.size("menu items' spacing", item.y - s.many("explorer-menu-item")[0].bottom, margin[0] + margin[2])
    c.font("menu item", label, "ControlContentThemeFontSize")
    c.text("menu item", label, "MenuFlyoutItemForeground")
    line = s.one("explorer-menu-separator")
    c.px("menu separator", line.h, "MenuFlyoutSeparatorHeight")
    c.size("menu separator's width", line.w, contents.w, EXACT)
    keys = s.one("explorer-menu-keys")
    c.text("menu keys", keys, "MenuFlyoutItemKeyboardAcceleratorTextForeground")
    c.fill("menu", contents, (contents.w / 2, contents.h - 3), "AcrylicBackgroundFillColorDefaultBrush-TintColor")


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
    listed = c.spec.sides("status-center-list-padding")
    c.size("card margin", card.x - flyout.x, listed[3])
    c.size("card padding", words.x - card.x, c.spec.sides("status-center-card-padding")[3])
    c.size("card padding above", words.y - card.y, c.spec.sides("status-center-card-padding")[0])
    c.font("card header", words, "status-center-header-size")
    detail = s.inside(card, lambda b: "explorer-card-detail" in b.data["classes"])
    c.font("card detail", detail, "status-center-detail-size")
    c.text("card detail", detail, "status-center-detail-foreground")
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
    window = "notes.md Properties"
    page, cards = s.one("explorer-properties-page", window=window), s.many("explorer-properties-card", window)
    padding = c.spec.sides("properties-page-padding")
    c.size("page padding", cards[0].x - page.x, padding[3])
    c.size("cards' spacing", cards[1].y - cards[0].bottom, c.spec.px("properties-page-spacing"))
    inside = c.spec.sides("properties-card-padding")
    icon = s.node(cards[0], "image")
    c.size("card padding", icon.x - cards[0].x, inside[3])
    c.size("card padding above", icon.y - cards[0].y, inside[0])
    c.px("icon", icon.w, "properties-icon-size")
    c.size("head spacing", s.node(cards[0], "entry").x - icon.right, c.spec.px("properties-card-column-spacing"))
    names = s.many("explorer-property-name", window)
    c.font("name", names[0], "properties-name-size", "properties-name-weight")
    c.text("name", names[0], "properties-name-foreground")
    above, below = s.many("explorer-property-value", window)[2:4]
    margin = c.spec.sides("properties-name-margin")
    gap = c.spec.px("properties-card-row-spacing") + margin[0] + margin[2]
    c.size("rows' spacing", below.y - above.bottom, gap, TEXT_TOLERANCE)
    c.fill("page", page, (4, 4), "ContentDialogBackground")
    c.fill("card", cards[0], (-8, 4), "ContentDialogBackground", "properties-card-background")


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
    over = ("toolbar-background", "toolbar-button-background-hover")
    hovered(c, "toolbar button, pointer over", s.one("explorer-appbar"), (4, 8), *over)
    rows = [b for b in s.boxes if b.data["node"] == "row"]
    hovered(c, "sidebar item, pointer over", rows[2], (-8, 6), "sidebar-item-background-hover")


@pytest.mark.parametrize("theme", THEMES)
@pytest.mark.parametrize("scale", SCALES)
def test_core_surfaces_match_the_look_spec(tmp_path: Path, scale: int, theme: str) -> None:
    config = f"output HEADLESS-1 resolution {1280 * scale}x{800 * scale} scale {scale}\n"
    with running(tmp_path, sway_config=config) as explorer:
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Home", "list item"))
        explorer.shell.pointer(1270, 790)  # out of the way: nothing is hovered
        if theme == "light":
            explorer.key("t", "ctrl-alt")  # Ctrl+Alt+T: the other palette (THEME-02)
        c = Check(explorer, Spec(theme), scale)
        assert explorer.wait(lambda: _themed(explorer, theme)), "the palette is shown"
        for surface in (tab_bar, toolbar, sidebar, home):
            surface(c)
        navigation_bar(c, crumbs=True)
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, "notes")
        navigation_bar(c, crumbs=True)
        details(c)
        hovers(c)
        explorer.shell.pointer(1270, 790)
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: any("explorer-grid-tile" in b["classes"] for b in explorer.boxes()))
        grid(c)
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
        # a finished job in the status center: a copy
        explorer.key("c", "ctrl")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.key("v", "ctrl")
        assert explorer.wait((explorer.home / "Music" / "notes.md").exists)
        assert explorer.act("Status center")
        assert explorer.wait(lambda: any("finished" in b["classes"] for b in explorer.boxes()))
        status_center(c)
        explorer.key("Escape")
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("Return", "alt")
        assert explorer.wait(lambda: "notes.md Properties" in explorer.titles())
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
