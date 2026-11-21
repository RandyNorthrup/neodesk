"""Shows an image wallpaper (argv[1]) and reports when it is drawn, and how often it was decoded."""

import sys
import threading

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.wallpaper.surface import Wallpaper  # noqa: E402

decodes: list[bool] = []  # one entry per decode: whether it ran on the main thread
real_decode = Gdk.Texture.new_from_file


def counted(file: Gio.File) -> Gdk.Texture:
    decodes.append(threading.current_thread() is threading.main_thread())
    return real_decode(file)


def main() -> int:
    setattr(Gdk.Texture, "new_from_file", counted)  # noqa: B010 - counts the decodes the surface makes
    Gtk.init()
    settings = config.WallpaperConfig(mode="image", image=sys.argv[1], fit="stretch")
    background = Wallpaper(settings, "/nonexistent")
    background.show()
    loop = GLib.MainLoop()

    def drawn() -> bool:
        pictures = [p for _w, p, _c in background.windows.values()]
        if pictures and all(p.get_paintable() is not None and p.get_mapped() for p in pictures):
            background.sync()  # the slideshow check and monitor changes call this again
            background.sync()
            GLib.timeout_add(300, report)
            return False
        return True

    def report() -> bool:
        print(f"drawn, decoded {len(decodes)} time(s), on the main thread: {any(decodes)}", flush=True)
        return False

    GLib.timeout_add(100, drawn)
    GLib.timeout_add(6000, loop.quit)
    loop.run()
    return 0


sys.exit(main())
