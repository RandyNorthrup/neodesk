"""AC-BAR-6: every built-in flyout opens inside the bar's process: opening one starts no program."""

import subprocess
import sys
from pathlib import Path
from typing import Any

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from neodesk import config, launching  # noqa: E402
from neodesk.bar import bars, window  # noqa: E402
from neodesk.settings.backends import network as net  # noqa: E402

started: list[str] = []


def record(kind: str) -> Any:  # noqa: ANN401 - stands in for functions of every signature
    def started_program(*args: object, **_kwargs: object) -> None:
        started.append(f"{kind}: {args[:2]}")  # recorded; nothing is started

    return started_program


def main() -> int:
    # Every way this process could start a program, recorded instead.
    launching.spawn = record("launching.spawn")
    subprocess.Popen = record("subprocess")  # type: ignore[misc]
    Gio.Subprocess.new = record("Gio.Subprocess")  # type: ignore[method-assign]
    Gio.SubprocessLauncher.spawnv = record("Gio.SubprocessLauncher")  # type: ignore[method-assign]
    GLib.spawn_async = record("GLib.spawn_async")
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    client = net.NM.Client.new(None)  # the test's mocked NetworkManager
    manager = bars.Bars(config.BarConfig(), display, bars.Feeds(None, client, None, None), Path.home())
    manager.show()
    bar = next(iter(manager.bars.values()))
    loop = GLib.MainLoop()

    def open_each() -> bool:
        opened = []
        for item in sorted(bars.FLYOUT_ITEMS):
            bar._clicked(item, bar.items[item], window.LEFT_BUTTON)
            opened.append(manager.open_item() == item)
            manager.close_flyout()
        print(f"every item opens its built-in flyout: {all(opened)}", flush=True)
        print(f"and no program was started: {started == []}", flush=True)
        loop.quit()
        return False

    GLib.timeout_add(500, open_each)
    loop.run()
    return 0


sys.exit(main())
