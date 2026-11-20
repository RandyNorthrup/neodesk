"""Renders the bar at 2x with fixed content and saves a screenshot of it to $NEODESK_TEST_SHOT, for review."""

import os
import subprocess
import sys
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, sources, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402

SETTLE_MS = 1500
SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
GRIM = "/usr/bin/grim"
BAR_REGION = "0,0 1280x30"


def main() -> int:
    socket = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("sway-ipc.*.sock"))
    subprocess.run(  # noqa: S603
        [SWAYMSG, "-s", str(socket), "output * scale 2 resolution 2560x1600"], check=True, capture_output=True
    )
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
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
    loop = GLib.MainLoop()

    def shoot() -> bool:
        subprocess.run([GRIM, "-g", BAR_REGION, os.environ["NEODESK_TEST_SHOT"]], check=True)  # noqa: S603
        loop.quit()
        return False

    GLib.timeout_add(SETTLE_MS, shoot)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
