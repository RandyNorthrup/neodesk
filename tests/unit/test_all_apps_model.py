"""AC-ALL-1/3 model: search, category, favourites-only and every sort order; pins and favourites state."""

from pathlib import Path

import pytest
from gi.repository import Gio, GioUnix, GLib

from neodesk import app_state
from neodesk.all_apps import model
from neodesk.desktop_entries import App
from neodesk.dock import pins
from neodesk.launcher.ranking import Usage
from neodesk.settings.backends.packages import PackageInfo, Source


def app(name: str, categories: tuple[str, ...], keywords: tuple[str, ...] = ()) -> App:
    ident = name.lower() + ".desktop"
    return App(ident, name, "", "", keywords, name.lower(), categories, f"/apps/{ident}", None)


APPS = [
    app("Browser", ("Network", "WebBrowser"), ("internet",)),
    app("Code", ("Development",)),
    app("Music", ("AudioVideo",)),
    app("Terminal", ("System", "TerminalEmulator")),
    app("Calculator", ("Utility",)),
]


def names(apps: list[App]) -> list[str]:
    return [a.name for a in apps]


def test_search_category_and_favourites_combine() -> None:
    favourites = {"code.desktop", "music.desktop"}.__contains__
    every = model.visible(APPS, "", model.ALL, favorites_only=False, favorites=favourites)
    assert names(every) == names(APPS)
    assert names(model.visible(APPS, "inter", model.ALL, favorites_only=False, favorites=favourites)) == ["Browser"]
    assert names(model.visible(APPS, "", "Media", favorites_only=False, favorites=favourites)) == ["Music"]
    assert names(model.visible(APPS, "", model.ALL, favorites_only=True, favorites=favourites)) == ["Code", "Music"]
    assert model.visible(APPS, "", "Internet", favorites_only=True, favorites=favourites) == []
    with pytest.raises(ValueError, match="unknown category"):
        model.visible(APPS, "", "Games", favorites_only=False, favorites=favourites)


def test_every_sort_order(tmp_path: Path) -> None:
    usage = Usage(tmp_path / "u.json")
    for key, uses, when in (
        ("app:code.desktop", 9, 100.0),
        ("app:music.desktop", 3, 300.0),
        ("app:browser.desktop", 5, 200.0),
    ):
        for _ in range(uses):
            usage.record(key, now=when)
    sizes = {
        a.filename: PackageInfo(Source.REPOSITORY, a.id, size, system=False)
        for a, size in zip(APPS, (300, 900, 50, 10, None), strict=True)
    }
    assert names(model.ordered(APPS, model.Sort.NAME, usage, sizes)) == [
        "Browser",
        "Calculator",
        "Code",
        "Music",
        "Terminal",
    ]
    assert names(model.ordered(APPS, model.Sort.NAME_DESC, usage, sizes)) == [
        "Terminal",
        "Music",
        "Code",
        "Calculator",
        "Browser",
    ]
    assert names(model.ordered(APPS, model.Sort.MOST_USED, usage, sizes))[:3] == ["Code", "Browser", "Music"]
    assert names(model.ordered(APPS, model.Sort.RECENT, usage, sizes))[:3] == ["Music", "Browser", "Code"]
    assert names(model.ordered(APPS, model.Sort.LARGEST, usage, sizes)) == [
        "Code",
        "Browser",
        "Music",
        "Terminal",
        "Calculator",
    ]


def test_favourites_persist_and_toggle(tmp_path: Path) -> None:
    path = tmp_path / "favorites.json"
    favs = app_state.Favorites(path)
    assert favs.toggle("code.desktop") is True
    assert favs.toggle("music.desktop") is True
    assert favs.toggle("code.desktop") is False
    assert app_state.Favorites(path).ids == ["music.desktop"]
    app_state.Favorites(path).discard("music.desktop")
    assert app_state.Favorites(path).ids == []
    path.write_text("not json")
    assert app_state.Favorites(path).ids == []


def test_pins_resolve_tokens_and_change() -> None:
    pinned = ("code.desktop", "missing.desktop", "music.desktop", "code.desktop")
    assert names(pins.resolve(pinned, APPS)) == ["Code", "Music"], "missing apps and duplicates are skipped"
    assert names(pins.resolve(("@terminal",), APPS)) == ["Terminal"]
    assert pins.pin(("code.desktop",), "music.desktop", APPS) == ("code.desktop", "music.desktop")
    assert pins.pin(("code.desktop",), "code.desktop", APPS) == ("code.desktop",)
    assert pins.unpin(("@terminal", "code.desktop"), "terminal.desktop", APPS) == ("code.desktop",)
    assert pins.is_pinned(("@terminal",), "terminal.desktop", APPS)
    assert not pins.is_pinned(("@terminal",), "code.desktop", APPS)


def _entry(folder: Path, name: str, program: str, *, hidden: bool) -> Gio.AppInfo:
    """A desktop entry running ``program``, which is made in ``folder``.

    GIO refuses an entry whose program is not there: the test once relied on Chrome and VS Code being in /usr/bin.
    """
    executable = folder / program
    executable.write_text("#!/bin/sh\n", encoding="utf-8")
    executable.chmod(0o755)
    text = f"[Desktop Entry]\nType=Application\nName={name}\nExec={executable} %U\nNoDisplay={str(hidden).lower()}\n"
    keys = GLib.KeyFile()
    keys.load_from_data(text, len(text.encode()), GLib.KeyFileFlags.NONE)
    info = GioUnix.DesktopAppInfo.new_from_keyfile(keys)
    assert info is not None
    return info


def test_a_hidden_default_pins_the_shown_app_running_the_same_program(tmp_path: Path) -> None:
    """Chrome's default-browser entry (com.google.Chrome.desktop) is hidden; the dock pins google-chrome.desktop."""
    shown = App("google-chrome.desktop", "Google Chrome", "", "", (), "google-chrome-stable", ("Network",), "", None)
    others = [*APPS, shown]
    assert pins.shown_id(_entry(tmp_path, "Google Chrome", "google-chrome-stable", hidden=True), others) == shown.id
    assert pins.shown_id(_entry(tmp_path, "Google Chrome", "google-chrome-stable", hidden=True), APPS) is None
    visible = _entry(tmp_path, "Code", "code", hidden=False)
    assert pins.shown_id(visible, others) == visible.get_id(), "a shown default is pinned as it is"
    assert pins.shown_id(None, others) is None
