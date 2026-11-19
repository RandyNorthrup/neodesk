"""Exercises Overlay and FlipCard behaviour inside a real compositor and prints one result per line."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.ui import a11y, flip, glass, orb, overlay, style  # noqa: E402

SETTLE_MS = 400
FLIP_WAIT_MS = 700


def main() -> int:
    Gtk.init()
    sheet_style = style.Stylesheet(model.builtin("slate"))
    loop = GLib.MainLoop()
    closed: list[bool] = []
    surface = overlay.Overlay("neodesk-kit-test", "Kit test", on_closed=lambda: closed.append(True))
    sheet, body = glass.sheet("Sheet")
    sheet.set_size_request(400, 300)
    surface.set_child(sheet)
    card = flip.FlipCard(Gtk.Label(label="front"), Gtk.Label(label="back"))
    body.append(card)  # on screen: a card nobody can see flips at once
    card.reduced_motion = True
    click = Gtk.GestureClick()

    def step_escape() -> bool:
        surface._key_pressed(Gtk.EventControllerKey(), Gdk.KEY_Escape, 0, Gdk.ModifierType(0))
        print(f"escape closes: {not surface.is_open}", flush=True)
        surface.open()
        GLib.timeout_add(SETTLE_MS, step_clicks)
        return False

    def step_clicks() -> bool:
        width, height = surface.window.get_width(), surface.window.get_height()
        surface._clicked(click, 1, width / 2, height / 2)
        print(f"click inside keeps open: {surface.is_open}", flush=True)
        surface._clicked(click, 1, 5, 5)
        print(f"click outside closes: {not surface.is_open}", flush=True)
        print(f"on_closed called: {len(closed)}", flush=True)
        card.flip()
        print(f"reduced-motion flip is instant: {card.showing_back}", flush=True)
        card.reduced_motion = False
        surface.open()  # the flip animates only on screen
        card.flip()  # back -> front, animated
        card.flip()  # ignored while busy
        GLib.timeout_add(FLIP_WAIT_MS, step_flip_done)
        return False

    def step_flip_done() -> bool:
        if card.busy:  # the test compositor draws slowly; wait for the card rather than a fixed time
            return True
        print(f"animated flip returns to the front, second flip ignored: {not card.showing_back}", flush=True)
        surface.close()
        surface.toggle()
        opened = surface.is_open
        surface.toggle()
        print(f"toggle opens then closes: {opened and not surface.is_open}", flush=True)
        sheet_style.use(model.builtin("sand"))
        print(f"stylesheet switches theme: {sheet_style.theme.key}", flush=True)
        disc = orb.OrbWidget(model.builtin("slate"))
        disc.set_awake(True)
        disc.set_theme(model.builtin("forest-green"))
        print(f"orb awake in new theme: {disc.awake} {disc.theme.key}", flush=True)
        print(f"system reduced motion is a bool: {isinstance(a11y.system_prefers_reduced_motion(), bool)}", flush=True)
        loop.quit()
        return False

    surface.open()
    GLib.timeout_add(SETTLE_MS, step_escape)
    loop.run()
    return 0


sys.exit(main())
