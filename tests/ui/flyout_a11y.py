"""Shows a bar flyout (sliders, rows, search) for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk.bar.flyouts import frame  # noqa: E402

RUN_FOR_MS = 20000
SHOWN_MS = 600


def announce() -> bool:
    print("mapped", flush=True)  # the probe waits for this line
    return False


def main() -> int:
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    monitor = display.get_monitors().get_item(0)
    assert isinstance(monitor, Gdk.Monitor)
    spec = frame.MenuSpec(
        "Sound",
        "Search sound",
        [frame.Column("name", name=True)],
        [frame.Section("OUTPUT", items=[frame.Item({"name": "Speakers"}, lambda: None, True)])],
        controls=[frame.Control("Output", 40, lambda _v: None)],
        controls_title="VOLUME",
    )
    menu = frame.Menu("audio-menu", frame.Anchor(monitor, 700, 60, 1280), spec)
    menu.open()
    GLib.timeout_add(SHOWN_MS, announce)
    loop = GLib.MainLoop()
    GLib.timeout_add(RUN_FOR_MS, loop.quit)
    loop.run()
    return 0


sys.exit(main())
