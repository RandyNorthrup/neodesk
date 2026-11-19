"""Shows a colour wallpaper and reports when it is mapped."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.wallpaper.surface import Wallpaper  # noqa: E402


def main() -> int:
    Gtk.init()
    background = Wallpaper(config.WallpaperConfig(mode="colour", colour="#2050a0"), "/nonexistent")
    background.show()
    loop = GLib.MainLoop()

    def report() -> bool:  # monitors may only appear once the display has answered
        windows = [w for w, _p, _c in background.windows.values()]
        if windows and all(w.get_mapped() for w in windows):
            print("mapped", flush=True)
            return False
        return True

    GLib.timeout_add(100, report)

    def stop() -> bool:
        loop.quit()
        return False

    GLib.timeout_add(4000, stop)
    loop.run()
    return 0


sys.exit(main())
