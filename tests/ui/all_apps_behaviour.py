"""Drives the All applications overlay inside a real compositor and prints one result per line."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config, paths  # noqa: E402
from neodesk.all_apps import window  # noqa: E402
from neodesk.settings.backends import packages  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import flip, style  # noqa: E402

SETTLE_MS = 300


def labels(face: object) -> list[str]:
    return [app.name for _tile, app in face.tiles]  # type: ignore[attr-defined]


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("sand"))
    dirs = paths.resolve()
    pins_seen: list[tuple[str, ...]] = []
    launched: list[str] = []
    removed: list[str] = []
    refuse = [False]

    def fake_uninstall(info: packages.PackageInfo) -> None:
        if refuse[0]:
            msg = "calc was not removed: the administrator password was not given"
            raise packages.UninstallError(msg)
        removed.append(info.package or "")

    overlay = window.AllApps(dirs, pins_seen.append, launch=launched.append, uninstall=fake_uninstall)
    loop = GLib.MainLoop()

    def step_open() -> bool:
        front = overlay.front
        print(f"grid lists every app by name: {labels(front) == ['Calculator', 'Test Browser']}", flush=True)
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
        overlay.flip()
        GLib.timeout_add(2 * flip.HALF_TURN_MS + 100, step_back)
        return False

    def step_back() -> bool:
        print(f"star flips to favorites: {overlay.card.showing_back}", flush=True)
        overlay.flip()
        GLib.timeout_add(2 * flip.HALF_TURN_MS + 100, step_uninstall)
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
        front.menu_items(browser)[0].activate()
        print(f"open launches and closes: {launched == [browser.filename] and not overlay.is_open}", flush=True)
        loop.quit()
        return False

    overlay.open()
    GLib.timeout_add(SETTLE_MS, step_open)
    loop.run()
    return 0


sys.exit(main())
