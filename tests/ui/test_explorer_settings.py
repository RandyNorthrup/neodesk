# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's Settings and the look it follows (round 5B: SET-*, KEY-34, SB-15, Q8, THEME-02/04/10, SET-APP-02).

Settings is driven as a user drives it (Ctrl+, the sidebar's Settings, its cards through the accessibility tree, the
Omnibar's search) and each setting is checked where it shows: in the files listed, the status bar, Home, the
dialogs, and in ``[explorer]`` of the sandbox's own config file. A setting changed in the file by another program is
taken at once, as NeoDesk's theme (its accent) is. Everything runs in the test session (tests/sandbox.py).
"""

import re
import subprocess
import sys
import time
import tomllib
from pathlib import Path

import pytest

from tests.images import save_png
from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, select, shows, wait_title
from tests.ui.test_explorer_look import SCROLL_ENDS_S, Screen, origin

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

CONFIG = Path(".config") / "neodesk" / "config.toml"
PAGES = ("General", "Appearance", "Layout", "Files & folders", "Advanced")
UNIVERSAL = re.compile(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d")
SIZE_BYTES = 2000  # 1.95 KiB in binary units, 2 KB in decimal
FAKE_PORTAL = Path(__file__).with_name("fake_portal.py")
DARK, LIGHT = 1, 2  # org.freedesktop.appearance color-scheme
WALLPAPER = 64  # a red square, as wide as high
TAB_STRIP_IN = 6  # a point this far below the window's top is in its tab strip (TabBar: 40 px high)


def kept(explorer: Explorer) -> dict[str, object]:
    """``[explorer]`` as the config file holds it now."""
    path = explorer.home / CONFIG
    if not path.exists():
        return {}
    table = tomllib.loads(path.read_text(encoding="utf-8")).get("explorer", {})
    assert isinstance(table, dict)
    return table


def configure(explorer: Explorer, text: str) -> None:
    """Write the config file as another program does (NeoDesk's Settings, an editor)."""
    explorer.shell.configure(text)


def open_settings(explorer: Explorer) -> None:
    explorer.key(",", "ctrl")
    wait_title(explorer, "Settings")


def click_item(explorer: Explorer, cls: str, text: str, *, last: bool = True) -> None:
    """Click the middle of the (last, or first) widget of class ``cls`` that holds the text ``text``."""
    s = Screen(explorer)
    found = [b for b in s.many(cls) if any(n.data["text"] == text for n in s.below(b))]
    assert found, f"no {cls} {text!r}"
    box = found[-1] if last else found[0]
    left, top = origin(explorer, box.data["window"])
    explorer.shell.click(left + box.x + box.w / 2, top + box.y + box.h / 2)


def click_switch(explorer: Explorer, header: str) -> None:
    """Click the switch of the card headed ``header``."""
    s = Screen(explorer)
    card = next(
        b
        for b in s.boxes
        if b.data["node"] == "box"
        and any(n.data["text"] == header for n in s.below(b))
        and any(n.data["node"] == "switch" for n in s.below(b))
        and b.w > b.h * 4
    )
    switch = next(n for n in s.below(card) if n.data["node"] == "switch")
    left, top = origin(explorer, switch.data["window"])
    explorer.shell.click(left + switch.x + switch.w / 2, top + switch.y + switch.h / 2)


def go_page(explorer: Explorer, page: str) -> None:
    """Click ``page`` in Settings' sidebar; its title is then shown."""
    click_item(explorer, "explorer-sidebar-item", page)
    assert explorer.wait(lambda: len(explorer.showing(page, "label")) > 1), f"{page} is not shown"


def tabs(explorer: Explorer) -> list[str]:
    """The titles of the window's tabs, in order."""
    return [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "page tab"]


def column_titles(explorer: Explorer) -> list[str]:
    """The titles of the Details view's columns."""
    s = Screen(explorer)
    header = s.node(s.one("explorer-details"), "header")
    return [str(b.data["text"]) for b in s.below(header) if b.data["text"]]


def files_shown(home: Path) -> None:
    (home / "Documents" / "big.bin").write_bytes(b"x" * SIZE_BYTES)


def test_settings_opens_in_a_tab_from_its_key_and_the_sidebar(tmp_path: Path) -> None:
    """SET-00, KEY-34, SB-15: Ctrl+, and the sidebar's Settings open Settings' pages in a tab of their own."""
    with running(tmp_path) as explorer:
        open_settings(explorer)
        for page in PAGES:
            assert explorer.has(page), f"the page {page} is listed"
        assert explorer.has("Date format"), "General is shown first"
        assert not explorer.has("About"), "no About page (the owner's decision)"
        go_page(explorer, "Appearance")
        assert explorer.wait(lambda: explorer.has("Backdrop"))
        explorer.key("t", "ctrl")  # another tab
        wait_title(explorer, "Home")
        click_item(explorer, "explorer-sidebar-item", "Settings", last=False)  # the main sidebar's footer
        assert explorer.wait(lambda: explorer.titles().count("Settings - File Explorer") == 1)
        assert sum(1 for n in explorer.shell.tree() if n["role"] == "page tab" and n["name"] == "Settings") == 2


def test_a_card_changes_its_setting_at_once_and_keeps_it(tmp_path: Path) -> None:
    """Q8: Settings writes ``[explorer]``; what it shows changes at once (SET-FLD-05: extensions)."""
    with running(tmp_path, prepare=files_shown) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        open_settings(explorer)
        go_page(explorer, "Files & folders")
        click_switch(explorer, "Show extensions for known file types")
        assert explorer.wait(lambda: kept(explorer).get("show_file_extensions") is False), (
            f"show_file_extensions kept: {kept(explorer).get('show_file_extensions')}"
        )
        explorer.key("Tab", "ctrl-shift")  # back to the folder's tab
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report") is not None and row(explorer, "report.txt") is None)


def test_a_change_to_the_file_is_taken_at_once(tmp_path: Path) -> None:
    """Settings made in the file by another program (SET-GEN-02, SET-FLD-13, SET-LAY-05, SET-APP-10)."""
    with running(tmp_path, prepare=files_shown) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: explorer.has("1.95 KiB"))
        assert "Type" in column_titles(explorer), "the Type column is shown by default"
        configure(
            explorer,
            '[explorer]\ndate_format = "universal"\nsize_format = "decimal"\nshow_type_column = false\n'
            'status_bar_item_count = "files_and_folders"\n',
        )
        assert explorer.wait(lambda: explorer.has("2 KB")), "decimal sizes"
        labels = [str(n["name"]) for n in explorer.shell.tree() if n["showing"]]
        assert explorer.wait(
            lambda: any(UNIVERSAL.fullmatch(str(n["name"])) for n in explorer.shell.tree() if n["showing"])
        ), f"universal dates: {labels[:40]}"
        assert explorer.wait(lambda: "Type" not in column_titles(explorer)), (
            f"the Type column is gone: {column_titles(explorer)}"
        )
        assert explorer.wait(lambda: explorer.has("3 files, 1 folder")), "Documents: three files and Projects"
        configure(explorer, "[explorer]\nshow_status_bar = false\n")
        assert explorer.wait(lambda: not explorer.has("3 files, 1 folder") and not explorer.has("4 items"))


def test_home_shows_the_widgets_chosen(tmp_path: Path) -> None:
    """SET-GEN-06."""
    with running(tmp_path) as explorer:
        assert explorer.wait(lambda: explorer.has("Quick access"))
        assert explorer.has("Drives")
        configure(explorer, "[explorer]\nshow_quick_access_widget = false\n")
        assert explorer.wait(lambda: not explorer.has("Quick access")), "Quick access goes from Home"
        assert explorer.has("Drives"), "the others stay"


def test_deleting_asks_as_the_setting_says(tmp_path: Path) -> None:
    """SET-FLD-10: never asks; SET-FLD-11: no warning when an extension changes."""
    with running(tmp_path) as explorer:
        configure(explorer, '[explorer]\ndelete_confirmation = "never"\nshow_file_extension_warning = false\n')
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("F2")
        assert explorer.wait(lambda: explorer.editing("notes.md") or explorer.editing("notes"))
        explorer.key("a", "ctrl")
        explorer.type("notes.txt")
        explorer.key("Return")
        assert explorer.wait((explorer.home / "Documents" / "notes.txt").exists), "renamed, not asked"
        assert "Rename" not in explorer.titles()
        select(explorer, "report")
        explorer.key("Delete")
        assert explorer.wait(lambda: not (explorer.home / "Documents" / "report.txt").exists()), "deleted, not asked"
        assert "Delete item" not in explorer.titles()


def test_a_new_tab_takes_the_default_order_and_layout(tmp_path: Path) -> None:
    """SET-LAY-02, SET-LAY-03: the default layout and sort."""

    def sized(home: Path) -> None:
        for name, size in (("a-small.txt", 1), ("b-large.txt", 9000), ("c-middle.txt", 300)):
            (home / "Documents" / name).write_bytes(b"x" * size)

    with running(tmp_path, prepare=sized) as explorer:
        configure(explorer, '[explorer]\ndefault_sort = "size"\ndefault_sort_descending = true\n')
        time.sleep(SCROLL_ENDS_S)
        explorer.key("t", "ctrl")
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "b-large.txt") is not None)
        names = [
            str(n["name"]).split(",")[0]
            for n in explorer.shell.tree()
            if n["showing"] and n["role"] in explorer_driver.ROW_ROLES and str(n["name"]).endswith(".txt")
        ]
        files = [n for n in names if n.endswith(".txt") and n[1] == "-"]
        assert files == ["b-large.txt", "c-middle.txt", "a-small.txt"], names


def test_one_click_opens_a_folder_when_asked(tmp_path: Path) -> None:
    """SET-FLD-08: "Always" for folders: a click opens it; "When using touch" (the default) only selects."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "Projects") is not None)
        s = Screen(explorer)
        cell = next(b for b in s.many("explorer-name-cell") if any(n.data["text"] == "Projects" for n in s.below(b)))
        left, top = origin(explorer, cell.data["window"])
        at = (left + cell.x + cell.w / 2, top + cell.y + cell.h / 2)
        explorer.shell.click(*at)
        time.sleep(SCROLL_ENDS_S)
        assert explorer.wait(lambda: "Projects" in explorer.selected_rows()[0] if explorer.selected_rows() else False)
        assert "Projects - File Explorer" not in explorer.titles(), "one click only selects by default"
        configure(explorer, '[explorer]\nopen_folders_with_single_click = "always"\n')
        time.sleep(SCROLL_ENDS_S)
        explorer.shell.click(*at)
        wait_title(explorer, "Projects")


def test_startup_and_the_open_window(tmp_path: Path) -> None:
    """SET-GEN-03 opens Home by default (H213), restores tabs on 'continue', and opens chosen 'pages'.

    SET-GEN-04 opens a folder from elsewhere as a tab in the existing window.
    """
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.open(str(explorer.home / "Music"))
        assert explorer.wait(lambda: explorer.titles() == ["Music - File Explorer"]), explorer.titles()
        explorer.key("w", "ctrl")  # the Music tab
        wait_title(explorer, "Documents")
        explorer.key("w", "ctrl")  # the last tab: the window closes
        assert explorer.wait(lambda: explorer.titles() == [])
        explorer.open()
        wait_title(explorer, "Home")
        configure(explorer, '[explorer]\nstartup = "continue"\n')
        time.sleep(SCROLL_ENDS_S)
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key("w", "ctrl")
        assert explorer.wait(lambda: explorer.titles() == [])
        explorer.open()
        wait_title(explorer, "Documents")
        configure(
            explorer,
            '[explorer]\nstartup = "pages"\nstartup_pages = ["Home", "' + str(explorer.home / "Music") + '"]\n',
        )
        time.sleep(SCROLL_ENDS_S)  # the file is taken when GLib tells of it
        explorer.key("w", "ctrl")
        assert explorer.wait(lambda: explorer.titles() == [])
        explorer.open()
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: tabs(explorer) == ["Home", "Music"]), tabs(explorer)


def test_system_default_follows_the_desktops_colour_scheme(tmp_path: Path) -> None:
    """THEME-02, Q2: "Use system setting" takes the desktop's preference (the settings portal), and follows it."""
    portal: list[subprocess.Popen[str]] = []

    def start(env: dict[str, str]) -> list[subprocess.Popen[bytes]]:
        started = subprocess.Popen(  # noqa: S603 - our interpreter and the repository's own stand-in
            [sys.executable, str(FAKE_PORTAL), str(LIGHT)],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        assert started.stdout is not None
        assert started.stdout.readline().strip() == "ready"
        portal.append(started)
        return [started]  # type: ignore[list-item]  # stopped with the session's other stand-ins

    def chosen(home: Path) -> None:
        (home / CONFIG).parent.mkdir(parents=True, exist_ok=True)
        (home / CONFIG).write_text('[explorer]\ntheme = "default"\n', encoding="utf-8")

    # GTK asks the portal for the desktop's settings where it finds one; on this private bus it is told to
    with running(tmp_path, prepare=chosen, services=start, extra_env={"GDK_DEBUG": "portals"}) as explorer:
        assert explorer.wait(lambda: shows(explorer, "fluent-light")), "the desktop prefers light"
        assert portal[0].stdin is not None
        assert portal[0].stdout is not None
        portal[0].stdin.write(f"{DARK}\n")
        portal[0].stdin.flush()
        assert portal[0].stdout.readline().strip() == "ok"
        assert explorer.wait(lambda: shows(explorer, "fluent-dark")), "and then dark"
        explorer.key("t", "ctrl-alt")
        assert explorer.wait(lambda: shows(explorer, "fluent-light")), "Ctrl+Alt+T chooses the other itself"
        assert explorer.wait(lambda: kept(explorer).get("theme") == "light")


def accent_of(theme: str) -> tuple[int, int, int]:
    """Fluent's dark-palette accent fill (SystemAccentColorLight2) of NeoDesk's ``theme`` (style.rs's derivation)."""
    theme_file = (
        Path(__file__).resolve().parents[2] / "crates" / "neodesk-core" / "src" / "theme" / "builtin" / f"{theme}.toml"
    )
    parsed = tomllib.loads(theme_file.read_text(encoding="utf-8"))
    accent = str(parsed.get("accent") or parsed["colors"]["accent"])
    base = (int(accent[1:3], 16), int(accent[3:5], 16), int(accent[5:7], 16))
    return (
        round(base[0] + (255 - base[0]) * 0.5),
        round(base[1] + (255 - base[1]) * 0.5),
        round(base[2] + (255 - base[2]) * 0.5),
    )


def test_the_accent_follows_neodesks_theme_at_once(tmp_path: Path) -> None:
    """THEME-04, Q3: the switch that is on is in the accent; NeoDesk's theme changed, it is in the new one."""
    with running(tmp_path) as explorer:
        explorer.shell.pointer(1270, 790)
        open_settings(explorer)
        go_page(explorer, "Files & folders")
        time.sleep(SCROLL_ENDS_S)

        def track() -> tuple[int, int, int]:
            s = Screen(explorer)
            switch = next(b for b in s.boxes if b.data["node"] == "switch" and b.data["sensitive"])
            left, top = origin(explorer, switch.data["window"])
            screen = explorer.shell.screen()
            return screen.at(round(left + switch.x + 6), round(top + switch.y + switch.h / 2))

        assert explorer.wait(lambda: track() == accent_of("slate")), track()
        configure(explorer, '[appearance]\ntheme = "rose-gold"\n')
        assert explorer.wait(lambda: track() == accent_of("rose-gold")), (
            f"{track()} is not rose-gold's {accent_of('rose-gold')}"
        )


def test_text_is_drawn_in_selawik(tmp_path: Path) -> None:
    """THEME-10, Q5: every label's face is Selawik, the face shipped with File Explorer."""
    with running(tmp_path) as explorer:
        faces = {b["font_face"] for b in explorer.boxes() if b["font_face"] is not None and b["text"]}
        assert faces == {"Selawik"}, faces


@pytest.mark.parametrize("backdrop", ["solid", "mica-alt", "acrylic"])
def test_the_backdrop_is_the_one_chosen(tmp_path: Path, backdrop: str) -> None:
    """SET-APP-02: None is Fluent's solid base; Mica Alt is drawn from the wallpaper; Acrylic asks for the blur."""
    picture = tmp_path / "wallpaper.png"
    save_png(WALLPAPER, WALLPAPER, bytes([255, 0, 0]) * WALLPAPER * WALLPAPER, picture)

    def prepare(home: Path) -> None:
        (home / CONFIG).parent.mkdir(parents=True, exist_ok=True)
        (home / CONFIG).write_text(
            f'[wallpaper]\nmode = "image"\nimage = "{picture}"\n\n[explorer]\nbackdrop = "{backdrop}"\n',
            encoding="utf-8",
        )

    with running(tmp_path, prepare=prepare) as explorer:
        explorer.shell.pointer(1270, 790)
        time.sleep(SCROLL_ENDS_S)
        s = Screen(explorer)
        area = next(b for b in s.boxes if b.data["kind"] == "NeodeskExplorerMica")
        asked = "explorer-acrylic" in area.data["classes"]
        assert asked == (backdrop == "acrylic"), f"the compositor's blur asked for: {asked}"
        left, top = origin(explorer, area.data["window"])
        # the tab strip's empty middle: the window's own backdrop (MainPage's root); below the address bar the pane and
        # the content sit on SidebarView's PaneBackground (LayerOnMicaBaseAlt), not on the backdrop itself
        colour = explorer.shell.screen().at(round(left + area.x + area.w / 2), round(top + area.y + TAB_STRIP_IN))
        red, _, blue = colour
        if backdrop == "solid":
            assert colour == (0x20, 0x20, 0x20), colour
        elif backdrop == "mica-alt":
            assert red > blue, f"a red wallpaper shows through Mica: {colour}"
        else:
            assert colour != (0x20, 0x20, 0x20), f"Acrylic is not the solid base: {colour}"
            assert red <= blue + 2, f"Acrylic is not drawn from the wallpaper: {colour}"


def test_settings_are_found_from_the_omnibar(tmp_path: Path) -> None:
    """SET-00: Settings' search (SettingsSearchIndexer): each result says where the setting is and goes to it."""
    with running(tmp_path) as explorer:
        open_settings(explorer)
        explorer.key("f", "ctrl")
        assert explorer.wait(lambda: explorer.has("Search settings...") or explorer.editing(""))
        explorer.type("thumb")
        explorer.key("Return")
        assert explorer.wait(lambda: explorer.has("Search results for `thumb`"))
        assert explorer.has("Files & folders"), "the result says its page"
        click_item(explorer, "explorer-settings-card", "Show thumbnails")
        assert explorer.wait(lambda: explorer.has("Behaviors")), "the setting's page is shown"
        explorer.key("f", "ctrl")
        explorer.type("no such thing")
        explorer.key("Return")
        assert explorer.wait(lambda: explorer.has("No settings match your search."))


def test_the_toolbar_and_status_icons_are_drawn_in_their_layers(tmp_path: Path) -> None:
    """THEME-05: a ThemedIcon is layered unless asked for its outline: the command bar's and the status center's."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        names = {b["icon_name"] for b in explorer.boxes() if b["icon_name"]}
        for key in ("cut", "copy", "paste", "rename", "delete", "properties", "new-item", "sorting", "statuscenter"):
            assert f"explorer-{key}-layered-symbolic" in names, f"{key}: {sorted(n for n in names if key in n)}"
        assert "explorer-navback-symbolic" in names, "the navigation buttons keep their glyphs"


NARROW = (624, 750)  # the owner's window beside a terminal on half the screen


@pytest.mark.parametrize("page", ["General", "Appearance", "Layout", "Files & folders", "Advanced"])
def test_settings_fit_a_narrow_window(tmp_path: Path, page: str) -> None:
    """SettingsPage narrowed to 624 px: its header and every card lie inside the window, and no command toolbar.

    SettingsCard wraps its control below its header under SettingsCardWrapThreshold; MainPageViewModel.ShowToolbar.
    """
    with running(tmp_path) as explorer:
        open_settings(explorer)
        go_page(explorer, page)
        explorer.shell.resize_screen(*NARROW)  # narrowed while shown, as a window tiled beside another is
        assert explorer.wait(
            lambda: bool(boxes := Screen(explorer).many("explorer-settings")) and boxes[0].w <= NARROW[0]
        )
        time.sleep(SCROLL_ENDS_S)
        s = Screen(explorer)
        width = s.one("explorer-settings").w
        if shows(explorer, "explorer-settings-header"):
            header = s.one("explorer-settings-header")
            assert header.x >= 0, f"the header starts outside the window: {header.x}"
        cards = s.many("explorer-settings-card")
        assert cards
        outside = [(b.x, b.w) for b in cards if b.x < 0 or b.x + b.w > width]
        assert not outside, f"cards outside the window's {width} px: {outside}"
        assert not shows(explorer, "explorer-toolbar"), "no command toolbar on Settings"
        shot = explorer.shell.screen()
        save_png(shot.width, shot.height, shot.pixels, tmp_path / "settings-narrow.png")


def test_home_has_no_command_toolbar(tmp_path: Path) -> None:
    """MainPageViewModel.ShowToolbar: no command toolbar on Home (nor Settings); a folder has it."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: shows(explorer, "explorer-toolbar")), "a folder has the toolbar"
        explorer.key("l", "ctrl")
        explorer.type("Home")
        explorer.key("Return")
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: not shows(explorer, "explorer-toolbar")), "Home has none"
