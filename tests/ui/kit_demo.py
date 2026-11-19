"""Shows every UI-kit widget in an open overlay, for the accessibility and behaviour tests."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.ui import a11y, flip, glass, orb, overlay, style  # noqa: E402

RUN_FOR_MS = 20000
MENU_DELAY_MS = 500


def main() -> int:
    Gtk.init()
    theme = model.builtin("rose-gold")
    style.Stylesheet(theme)
    loop = GLib.MainLoop()

    def closed() -> None:
        print("closed", flush=True)
        loop.quit()

    surface = overlay.Overlay("neodesk-kit-demo", "Kit demo", on_closed=closed)
    sheet, body = glass.sheet("All applications")
    chips = Gtk.Box(spacing=6)
    chips.append(glass.chip("All", active=True, on_toggled=lambda: None))
    chips.append(glass.chip("Internet", active=False, on_toggled=lambda: None))
    body.append(chips)
    grid = Gtk.FlowBox()
    tile = glass.tile("Files", None, lambda: print("activated Files", flush=True))
    grid.append(tile)
    grid.append(glass.tile("Browser", None, lambda: None))
    front, back = Gtk.Label(label="front"), Gtk.Label(label="back")
    card = flip.FlipCard(front, back)
    body.append(card)
    body.append(grid)
    star = Gtk.Button(icon_name="starred-symbolic")
    a11y.name(star, "Show favorites")
    star.connect("clicked", lambda *_: card.flip())
    body.append(star)
    disc = orb.OrbWidget(theme)
    disc.set_size_request(72, 72)
    a11y.name(disc, "NeoDesk dock")
    body.append(disc)
    menu = glass.context_menu(
        tile,
        "Files",
        [
            glass.MenuItem("Open", "document-open-symbolic", lambda: None),
            glass.MenuItem("Uninstall…", "user-trash-symbolic", lambda: None, enabled=False),
        ],
    )
    surface.set_child(sheet)
    surface.window.connect("map", lambda *_: print("mapped", flush=True))
    surface.open()

    def show_menu() -> bool:
        menu.popup()
        return False

    def stop() -> bool:
        loop.quit()
        return False

    GLib.timeout_add(MENU_DELAY_MS, show_menu)
    GLib.timeout_add(RUN_FOR_MS, stop)
    loop.run()
    return 0


sys.exit(main())
