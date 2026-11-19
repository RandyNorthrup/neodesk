"""Drives the Settings overlay inside a real compositor and prints one result per line."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui.settings_app import build  # noqa: E402

SETTLE_MS = 300


def widgets[W: Gtk.Widget](root: Gtk.Widget, kind: type[W]) -> list[W]:
    found: list[W] = []
    child = root.get_first_child()
    while child is not None:
        if isinstance(child, kind):
            found.append(child)
        found += widgets(child, kind)
        child = child.get_next_sibling()
    return found


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("powder-blue"))
    settings, desktop = build()
    loop = GLib.MainLoop()

    def step() -> bool:
        print(f"opens on the requested page: {settings.current == 'privacy' and settings.is_open}", flush=True)
        page = settings.page("privacy")
        switch = widgets(page.root, Gtk.Switch)[0]
        switch.set_active(not switch.get_active())
        print(f"a switch changes the real setting: {desktop.load().search.web_suggestions is False}", flush=True)
        print(f"advanced settings are behind an expander: {not page.expander.get_expanded()}", flush=True)
        page.expander.set_expanded(True)
        entries = widgets(page.root, Gtk.Entry)
        entries[0].set_text("~/does-not-exist")
        entries[0].emit("activate")
        shown = page.message.get_visible() and "not a folder" in page.message.get_label()
        print(
            f"an invalid value is explained and not saved: {shown and desktop.load().search.indexed_folders == ('~',)}",
            flush=True,
        )
        settings.list.select_row(settings.list.get_row_at_index(4))
        print(f"the sidebar switches pages: {settings.current == 'about'}", flush=True)
        dock = settings.page("dock")
        dock.expander.set_expanded(True)
        sliders = widgets(dock.root, Gtk.Scale)
        sliders[1].set_value(100)
        print(f"a slider changes the real setting: {desktop.load().dock.orb_size == 100}", flush=True)
        desktop.set_config("dock", "orb_size", 64)
        settings.show_page("dock")
        print(f"pages re-read values changed elsewhere: {sliders[1].get_value() == 64}", flush=True)
        print(f"toggle closes: {not settings.toggle()}", flush=True)
        loop.quit()
        return False

    settings.open("privacy")
    GLib.timeout_add(SETTLE_MS, step)
    loop.run()
    return 0


sys.exit(main())
