# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Opening a file (OPS-18, OPS-19): with its app, or by choosing one when none is installed for it.

`gio open` was started for every file and failed where nobody saw it, so a double click did nothing (#224). A link to a
web page (`.url`, `.webloc`) opens the page itself (#226).
"""

import plistlib
import subprocess
from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import focused, select, wait_title
from tests.ui.test_explorer_properties import node

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

READER = "[Desktop Entry]\nType=Application\nName=Reader\nExec=/usr/bin/true %U\n"
MODELER = "[Desktop Entry]\nType=Application\nName=Modeler\nExec=/usr/bin/true %f\n"
PLOTTER = "[Desktop Entry]\nType=Application\nName=plotter\nExec=/usr/bin/true %f\n"
GAME = "[Desktop Entry]\nType=Application\nName=Game\nExec=/usr/bin/true\n"
SHOP = "[Desktop Entry]\nType=Application\nName=Shop\nExec=/usr/bin/true %U\nMimeType=x-scheme-handler/shop;\n"
LISTED = "[Default Applications]\ntext/plain=reader.desktop\nx-scheme-handler/https=reader.desktop\n"
APPS = {
    "reader.desktop": READER,
    "modeler.desktop": MODELER,
    "plotter.desktop": PLOTTER,
    "game.desktop": GAME,
    "shop.desktop": SHOP,
    "mimeapps.list": LISTED,
}
PAGE = "https://example.org/page?a=1&b=2"
# A type of file that no installed app can have, so that the tests pass on any machine.
TYPE = """<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-neodesk-test"><glob pattern="*.ndtest"/></mime-type>
</mime-info>
"""
UPDATE_TIMEOUT_S = 10


def add_type(home: Path) -> None:
    mime = home.parent / "data" / "mime"
    (mime / "packages").mkdir(parents=True)
    (mime / "packages" / "neodesk-test.xml").write_text(TYPE, encoding="utf-8")
    subprocess.run(  # noqa: S603
        ["update-mime-database", str(mime)],  # noqa: S607 - from PATH, as the package manager runs it
        check=True,
        timeout=UPDATE_TIMEOUT_S,
    )


def files(home: Path) -> None:
    add_type(home)
    documents = home / "Documents"
    (documents / "clip.ndtest").write_bytes(b"\x00\x01clip")
    (documents / "windows.url").write_text(f"[InternetShortcut]\r\nURL={PAGE}\r\n", encoding="utf-8")
    (documents / "mac.webloc").write_bytes(plistlib.dumps({"URL": PAGE}, fmt=plistlib.FMT_BINARY))
    (documents / "local.url").write_text("[InternetShortcut]\r\nURL=file:///usr/bin/true\r\n", encoding="utf-8")


def open_item(explorer: Explorer, stem: str) -> None:
    select(explorer, stem)
    explorer.key("Return")


def started(explorer: Explorer) -> list[list[str]]:
    """What was started, without the systemd scope around it."""
    return [command[command.index("--") + 1 :] if "--" in command else command for command in explorer.shell.launches()]


def documents_shown(explorer: Explorer) -> Path:
    documents = explorer.home / "Documents"
    explorer.go(documents)
    wait_title(explorer, "Documents")
    return documents


def test_a_file_that_no_app_opens_asks_for_one(tmp_path: Path) -> None:
    with running(tmp_path, prepare=files, apps=APPS) as explorer:
        documents = documents_shown(explorer)
        open_item(explorer, "clip")
        title = "Select an app to open this .ndtest file"
        assert explorer.wait(lambda: explorer.has(title, "label")), "it says that an app is missing"
        assert explorer.has("Open App Store", "button")
        assert started(explorer) == [], "nothing is started that would fail unseen"
        explorer.key("Escape")
        assert explorer.wait(lambda: not explorer.has(title, "label"))

        open_item(explorer, "clip")
        assert explorer.wait(lambda: explorer.has(title, "label"))
        # none of the apps is for it, so none is chosen yet: a second Enter must not open the file with any of them
        assert explorer.wait(lambda: focused(explorer)[0] == "list item")
        assert not node(explorer, "OK", "button")["sensitive"]
        apps = [str(n["name"]) for n in explorer.shell.tree() if n["role"] == "list item" and n["showing"]]
        assert [name for name in apps if name in {"Modeler", "plotter", "Reader"}] == ["Modeler", "plotter", "Reader"]
        assert not {"Game", "Shop"} & set(apps), "only apps that open files"
        explorer.key("Return")
        assert started(explorer) == []
        assert explorer.wait(lambda: node(explorer, "OK", "button")["sensitive"])
        explorer.key("Tab")  # the list of apps is one stop, however many there are
        assert focused(explorer) == ("check box", "Always use this app")
        explorer.key("space")
        assert explorer.act("OK", "button")
        assert explorer.wait(lambda: len(started(explorer)) == 1)
        chosen = started(explorer)[0]
        assert chosen[:2] == ["gio", "launch"], chosen
        assert chosen[-1] == (documents / "clip.ndtest").as_uri(), chosen

        open_item(explorer, "clip")  # it has an app from now on
        assert explorer.wait(lambda: len(started(explorer)) == 2)
        assert started(explorer)[1] == ["gio", "open", (documents / "clip.ndtest").as_uri()]


def test_files_of_one_type_ask_once(tmp_path: Path) -> None:
    def two(home: Path) -> None:
        add_type(home)
        for name in ("one.ndtest", "two.ndtest"):
            (home / "Videos" / name).parent.mkdir(exist_ok=True)
            (home / "Videos" / name).write_bytes(b"\x00\x01clip")

    with running(tmp_path, prepare=two, apps=APPS) as explorer:
        videos = explorer.home / "Videos"
        explorer.go(videos)
        wait_title(explorer, "Videos")
        select(explorer, "one")
        explorer.key("a", "ctrl")
        explorer.key("Return")
        title = "Select an app to open these 2 files"
        assert explorer.wait(lambda: explorer.has(title, "label"))
        explorer.key("Down")
        assert explorer.wait(lambda: node(explorer, "OK", "button")["sensitive"])
        explorer.key("Return")  # on the chosen app: the same as OK
        assert explorer.wait(lambda: len(started(explorer)) == 1)
        assert started(explorer)[0][-2:] == [(videos / name).as_uri() for name in ("one.ndtest", "two.ndtest")]
        assert not explorer.has("Open App Store", "button"), "one dialog for both"


def test_an_app_gets_all_of_its_files_at_once_and_in_order(tmp_path: Path) -> None:
    def four(home: Path) -> None:
        for name in ("one.txt", "three.txt", "two.txt"):
            (home / "Music" / name).parent.mkdir(exist_ok=True)
            (home / "Music" / name).write_text(name, encoding="utf-8")
        (home / "Music" / "page.url").write_text(f"[InternetShortcut]\r\nURL={PAGE}\r\n", encoding="utf-8")

    with running(tmp_path, prepare=four, apps=APPS) as explorer:
        music = explorer.home / "Music"
        explorer.go(music)
        wait_title(explorer, "Music")
        select(explorer, "one")
        explorer.key("a", "ctrl")
        explorer.key("Return")
        assert explorer.wait(lambda: len(started(explorer)) == 2)
        together, shortcut = started(explorer)
        assert together[:2] == ["gio", "launch"]
        assert Path(together[2]).name == "reader.desktop"
        assert together[3:] == [(music / name).as_uri() for name in ("one.txt", "three.txt", "two.txt")]
        assert shortcut == ["gio", "open", PAGE], "a shortcut opens its page"


def test_the_app_store_can_have_an_app_for_it(tmp_path: Path) -> None:
    with running(tmp_path, prepare=files, apps=APPS) as explorer:
        documents_shown(explorer)
        open_item(explorer, "clip")
        assert explorer.wait(lambda: explorer.has("Open App Store", "button"))
        assert explorer.act("Open App Store", "button")
        assert explorer.wait(lambda: started(explorer) == [["neodesk-store"]]), started(explorer)


def test_a_link_file_opens_its_page_and_nothing_on_this_computer(tmp_path: Path) -> None:
    with running(tmp_path, prepare=files, apps=APPS) as explorer:
        documents_shown(explorer)
        for count, stem in enumerate(("windows", "mac"), start=1):
            open_item(explorer, stem)
            assert explorer.wait(lambda count=count: len(started(explorer)) == count), started(explorer)  # type: ignore[misc]
            assert started(explorer)[-1] == ["gio", "open", PAGE]
        open_item(explorer, "local")
        assert explorer.wait(lambda: explorer.has("\u201clocal.url\u201d does not contain a web address."))
        assert len(started(explorer)) == 2, "nothing is started"
