"""A checked check and radio on NeoDesk's glass, shown in a compositor for tests/ui/test_check_colours.py.

``check_colours.py THEME`` shows a window with a checked check box and a selected radio inside ``.neodesk-glass``,
styled by the theme's stylesheet, then prints ``check X Y W H`` and ``radio X Y W H`` (each mark's box in the
window, which the compositor shows at the output's corner) and ``ready``, and stays until it is ended.
"""

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tests.ui import layer_shell  # noqa: E402

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.theme.render import neodesk_css  # noqa: E402

SHOW_MS = 500


def main() -> int:
    Gtk.init()
    provider = Gtk.CssProvider()
    provider.load_from_string(neodesk_css.render(model.builtin(sys.argv[1])))
    window = Gtk.Window(title="checks")
    Gtk.StyleContext.add_provider_for_display(window.get_display(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
    box.add_css_class("neodesk-glass")
    check = Gtk.CheckButton(label="Check", active=True)
    first = Gtk.CheckButton(label="Radio")
    radio = Gtk.CheckButton(label="Radio", group=first, active=True)
    for widget in (check, first, radio):
        box.append(widget)
    window.set_child(box)
    window.fullscreen()  # at the output's corner, without the compositor's title bar
    window.present()

    def tell() -> bool:
        for name, button in (("check", check), ("radio", radio)):
            mark = button.get_first_child()  # the check or radio node
            assert mark is not None
            found, bounds = mark.compute_bounds(window)
            assert found
            print(name, bounds.get_x(), bounds.get_y(), bounds.get_width(), bounds.get_height(), flush=True)
        print("ready", flush=True)
        return False

    GLib.timeout_add(SHOW_MS, tell)
    GLib.MainLoop().run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
