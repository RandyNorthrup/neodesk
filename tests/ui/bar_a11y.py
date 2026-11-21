"""Shows NeoDesk's bar with example content for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, sources, window  # noqa: E402

RUN_FOR_MS = 20000
SHOWN_MS = 1500


def announce() -> bool:
    print("mapped", flush=True)  # the probe waits for this line
    return False


def main() -> int:
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    window.install_css(display)
    monitor = display.get_monitors().get_item(0)
    assert isinstance(monitor, Gdk.Monitor)
    connector = monitor.get_connector() or ""
    bar = window.Bar(monitor, connector, window.Wiring(window.Commands.of(config.BarConfig()), lambda _n: None))
    state = bars.state_example()
    state.workspaces = sources.Workspaces(
        (sources.Workspace(1, "1", connector), sources.Workspace(2, "2", connector)), {connector: 2}
    )
    bar.update(state)
    bar.show()
    GLib.timeout_add(SHOWN_MS, announce)
    loop = GLib.MainLoop()
    GLib.timeout_add(RUN_FOR_MS, loop.quit)
    loop.run()
    return 0


sys.exit(main())
