"""Drives the All applications overlay inside a real compositor and prints one result per line."""

import os
import sys
from collections.abc import Callable
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.all_apps import window  # noqa: E402
from neodesk.settings.backends import packages  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import flip, style  # noqa: E402
from tests.ui import scratch_home  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

SETTLE_MS = 300


LIGHT_TEXT = 0.6  # relative luminance; the themes' body text is 0.7-0.9
TYPED = "brow"
KEY_INTERVAL_MS = 300  # longer than GTK's ~150 ms search delay, so every letter runs a search (as "abc" became "cab")
SEARCH_SETTLE_MS = 600  # past GTK's search delay and the refresh it triggers
POLL_MS = 50


def labels(face: object) -> list[str]:
    return [app.name for _tile, app in face.tiles]  # type: ignore[attr-defined]


def type_slowly(entry: Gtk.SearchEntry, letters: str, then: Callable[[], object]) -> None:
    """Type ``letters`` into ``entry`` one at a time at the cursor, then call ``then``.

    Like a keyboard, each letter comes after the previous search has run. (The hidden side's delayed copy used
    to overwrite the text and send the cursor back to the start: "abc" became "cab".)
    """
    text = entry.get_delegate()
    assert isinstance(text, Gtk.Text), "a search entry edits through its Gtk.Text"
    left = list(letters)

    def key() -> bool:
        if not left:
            then()
            return False
        position = text.get_position()
        text.get_buffer().insert_text(position, left.pop(0), 1)
        text.set_position(position + 1)
        return True

    GLib.timeout_add(KEY_INTERVAL_MS, key)


def flip_to_front(overlay: window.AllApps, then: Callable[[], object]) -> None:
    """Turn the card to the front, then call ``then`` once no flip is running.

    A flip is ignored while one is running, so this waits for the card rather than guessing how long a flip takes.
    """

    def poll() -> bool:
        if overlay.card.busy:
            return True
        if overlay.card.showing_back:
            overlay.back.star.emit("clicked")  # the back's button (all applications) turns it round again
            return True
        then()
        return False

    GLib.timeout_add(POLL_MS, poll)


NEW_APP = "[Desktop Entry]\nType=Application\nName=New Editor\nExec=true\nCategories=Utility;\n"

CATALOGUED: list[tuple[str, ...]] = []  # every package read the overlay asked for
_real_catalogue = packages.catalogue


def counted_catalogue(files: tuple[str, ...]) -> dict[str, packages.PackageInfo]:
    CATALOGUED.append(files)
    return _real_catalogue(files)


def same_layout(front: window._Face, back: window._Face) -> bool:
    """The same search, chips, sort and tile size on both sides; only the tiles shown (and the prompt) differ."""
    tile_size = {t.get_width() for t, _a in front.tiles} == {t.get_width() for t, _a in back.tiles}
    return (
        list(front.chip_buttons) == list(back.chip_buttons)
        and back.search.get_visible()  # its own placeholder: "Search favorites"
        and front.sort_menu.get_selected() == back.sort_menu.get_selected()
        and front.root.get_width() == back.root.get_width()
        and tile_size
    )


def finish(overlay: window.AllApps, launched: list[str], loop: GLib.MainLoop) -> None:
    front = overlay.front
    print(f"an app installed while it shows appears: {'New Editor' in labels(front)}", flush=True)
    browser = next(app for _t, app in front.tiles if app.name == "Test Browser")
    front.menu_items(browser)[0].activate()
    print(f"open launches and closes: {launched == [browser.filename] and not overlay.is_open}", flush=True)
    loop.quit()


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("sand"))
    dirs = scratch_home.test_dirs()
    pins_seen: list[tuple[str, ...]] = []
    launched: list[str] = []
    removed: list[str] = []
    refuse = [False]

    def fake_uninstall(info: packages.PackageInfo) -> None:
        if refuse[0]:
            msg = "calc was not removed: the administrator password was not given"
            raise packages.UninstallError(msg)
        removed.append(info.package or "")

    packages.catalogue = counted_catalogue  # type: ignore[assignment]  # counts the package reads
    overlay = window.AllApps(dirs, pins_seen.append, launch=launched.append, uninstall=fake_uninstall)
    loop = GLib.MainLoop()

    def step_open() -> bool:
        front = overlay.front
        print(f"grid lists every app by name: {labels(front) == ['Calculator', 'Test Browser']}", flush=True)
        # The test desktop's colour scheme is GTK's default (light), as on a fresh install: text on the dark
        # glass must still be light. With GTK's light style it was dark grey, barely visible.
        tile_box = front.tiles[0][0].get_child()
        tile_label = tile_box.get_last_child() if tile_box is not None else None
        assert isinstance(tile_label, Gtk.Label), "a tile is its icon above its name"
        text = tile_label.get_color()
        light = 0.2126 * text.red + 0.7152 * text.green + 0.0722 * text.blue
        print(f"tile names are light text on the glass: {light > LIGHT_TEXT}", flush=True)
        scheme = Gtk.Settings.get_default().props.gtk_interface_color_scheme  # type: ignore[union-attr]
        print(f"GTK draws its own parts dark: {scheme == Gtk.InterfaceColorScheme.DARK}", flush=True)
        overlay.query = "brow"
        overlay.refresh()
        print(f"search filters: {labels(front) == ['Test Browser']}", flush=True)
        overlay.query = ""
        front.chip_buttons["Utilities"].set_active(True)
        print(f"category chip filters: {labels(front) == ['Calculator']}", flush=True)
        front.chip_buttons["All"].set_active(True)
        browser = next(app for _t, app in front.tiles if app.name == "Test Browser")
        items = [item.label for item in front.menu_items(browser)]
        print(f"menu entries: {items[:3] == ['Open', 'Add to favorites', 'Pin to dock']}", flush=True)
        front.menu_items(browser)[1].activate()
        print(f"favourite shows on the back only: {labels(overlay.back) == ['Test Browser']}", flush=True)
        print(
            f"menu reflects the favourite: {front.menu_items(browser)[1].label == 'Remove from favorites'}", flush=True
        )
        front.menu_items(browser)[2].activate()
        pinned = config.load(dirs.config_file).dock.pinned
        print(f"pin updates the config and the dock: {browser.id in pinned and len(pins_seen) == 1}", flush=True)
        print(f"menu reflects the pin: {front.menu_items(browser)[2].label == 'Unpin from dock'}", flush=True)
        front.star.emit("clicked")  # the star at the bottom of the card
        GLib.timeout_add(2 * flip.HALF_TURN_MS + 100, step_back)
        return False

    def step_back() -> bool:
        if overlay.card.busy:  # the test compositor draws slowly; wait for the card rather than a fixed time
            return True
        print(f"star flips to favorites: {overlay.card.showing_back}", flush=True)
        print(f"the favourites side is laid out as the front: {same_layout(overlay.front, overlay.back)}", flush=True)
        GLib.timeout_add(POLL_MS, step_flip_to_front)
        return False

    def step_flip_to_front() -> bool:
        flip_to_front(overlay, then=lambda: type_slowly(overlay.front.search, TYPED, then=after_typing))
        return False

    def after_typing() -> None:
        GLib.timeout_add(SEARCH_SETTLE_MS, step_typed)

    def step_typed() -> bool:
        front = overlay.front
        text = front.search.get_text()
        print(f"typing keeps every letter in order: {text == TYPED}", flush=True)
        print(f"the cursor stays after the last letter: {front.search.get_position() == len(TYPED)}", flush=True)
        print(f"the typed search filters: {labels(front) == ['Test Browser']}", flush=True)
        escape = next(
            c
            for c in overlay.surface.window.observe_controllers()
            if isinstance(c, Gtk.EventControllerKey) and c.get_propagation_phase() == Gtk.PropagationPhase.CAPTURE
        )
        escape.emit("key-pressed", Gdk.KEY_Escape, 0, Gdk.ModifierType(0))  # taken before the focused search sees it
        print(f"Esc closes it, the search focused: {not overlay.is_open}", flush=True)
        overlay.open()
        print(f"opening again starts with an empty search: {front.search.get_text() == ''}", flush=True)
        kept = [tile for tile, _app in front.tiles]
        overlay.surface.close()
        overlay.open()
        same = len(kept) == len(front.tiles) and all(a is b for a, (b, _app) in zip(kept, front.tiles, strict=True))
        print(f"opening again keeps the tiles and reads the packages once: {same and len(CATALOGUED) == 1}", flush=True)
        front.search.set_text("")
        GLib.timeout_add(SEARCH_SETTLE_MS, step_uninstall)
        return False

    def step_uninstall() -> bool:
        front = overlay.front
        calc = next(app for _t, app in front.tiles if app.name == "Calculator")
        overlay.packages[calc.filename] = packages.PackageInfo(packages.Source.REPOSITORY, "calc", 1, system=False)
        refuse[0] = True
        front.ask_uninstall(calc)
        front._uninstall(calc)
        shown = front.confirm.get_visible() and "password" in front.confirm.get_first_child().get_label()  # type: ignore[union-attr]
        print(f"a refused uninstall says why and keeps the app: {shown and 'Calculator' in labels(front)}", flush=True)
        refuse[0] = False
        front._uninstall(calc)
        print(f"uninstall removes the app: {removed == ['calc'] and 'Calculator' not in labels(front)}", flush=True)
        system = packages.PackageInfo(packages.Source.REPOSITORY, "sddm", 1, system=True)
        browser = next(app for _t, app in front.tiles if app.name == "Test Browser")
        overlay.packages[browser.filename] = system
        last = front.menu_items(browser)[3]
        print(f"system apps cannot be uninstalled: {not last.enabled and 'cannot' in last.label}", flush=True)
        applications = Path(os.environ["XDG_DATA_HOME"]) / "applications"
        (applications / "new-editor.desktop").write_text(NEW_APP, encoding="utf-8")  # installed while it shows
        when(lambda: "New Editor" in labels(front), lambda: finish(overlay, launched, loop))
        return False

    overlay.open()
    GLib.timeout_add(SETTLE_MS, step_open)
    loop.run()
    return 0


sys.exit(main())
