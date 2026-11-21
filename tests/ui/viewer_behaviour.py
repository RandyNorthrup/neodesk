"""Drives the image viewer inside a real compositor and prints one result per line.

VIEWER_PICTURES names an empty folder the scenario fills with pictures (and files that are not pictures).
"""

import os
import struct
import subprocess
import sys
import threading
from pathlib import Path

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk  # noqa: E402

from neodesk.viewer import app, window, zoom  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

NONE, CTRL, SHIFT = Gdk.ModifierType(0), Gdk.ModifierType.CONTROL_MASK, Gdk.ModifierType.SHIFT_MASK
# Well inside the test's own limit: a viewer that breaks the chain of steps (an exception in a step, a window that
# never closes) must still end the scenario, so the results so far are reported instead of a timeout.
SCENARIO_LIMIT_S = 90
ORDER = ["b 2.png", "b 10.png", "broken.png", "c.jpg"]
BIG, SMALL, PORTRAIT, LANDSCAPE = (2400, 1600), (300, 200), (400, 600), (600, 400)
TIMES, DOT = "\N{MULTIPLICATION SIGN}", "\N{MIDDLE DOT}"
# An Exif block that says "turn 90 degrees clockwise to show" (orientation 6), big-endian TIFF with one tag.
EXIF_ROTATE_CW = b"Exif\0\0MM\0*" + struct.pack(">IHHHIHHI", 8, 1, 0x0112, 3, 1, 6, 0, 0)


def picture(path: Path, size: tuple[int, int], colour: int) -> None:
    pixbuf = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, *size)
    assert pixbuf is not None
    pixbuf.fill(colour)
    if path.suffix == ".jpg":
        _ok, data = pixbuf.save_to_bufferv("jpeg", [], [])
        app1 = b"\xff\xe1" + struct.pack(">H", len(EXIF_ROTATE_CW) + 2) + EXIF_ROTATE_CW
        path.write_bytes(data[:2] + app1 + data[2:])  # right after the start-of-image marker
    else:
        pixbuf.savev(str(path), "png", [], [])


def fill(folder: Path) -> None:
    picture(folder / "b 2.png", BIG, 0x4080C0FF)
    picture(folder / "b 10.png", SMALL, 0xC04080FF)
    picture(folder / "c.jpg", LANDSCAPE, 0x40C080FF)  # stored landscape, shown portrait
    picture(folder / ".hidden.png", (10, 10), 0xFFFFFFFF)
    (folder / "broken.png").write_bytes(b"not a picture")
    (folder / "notes.txt").write_text("not a picture", encoding="utf-8")


decodes: list[bool] = []  # one entry per decode: whether it ran on the main thread
real_decode = GdkPixbuf.Pixbuf.new_from_file


def counted(path: str) -> GdkPixbuf.Pixbuf | None:
    decodes.append(threading.current_thread() is threading.main_thread())
    return real_decode(path)


def report(claim: str, *, holds: bool) -> None:
    print(f"{claim}: {holds}", flush=True)


class Scenario:
    def __init__(self, folder: Path) -> None:
        self.folder = folder
        self.app = app.ViewerApp()
        self.first: list[window.Viewer] = []
        self.second: subprocess.Popen[bytes] | None = None
        self.fitted = 0.0

    @property
    def viewer(self) -> window.Viewer:
        return self.first[0]

    def press(self, keyval: int, state: Gdk.ModifierType = NONE) -> None:
        self.viewer.key_pressed(keyval, state)

    def name(self) -> str:
        return self.viewer.title.get_text()

    def size(self) -> tuple[int, int]:
        paintable = self.viewer.picture.get_paintable()
        return (paintable.get_intrinsic_width(), paintable.get_intrinsic_height()) if paintable else (0, 0)

    def drawn(self) -> tuple[int, int]:
        """The size the picture is drawn at (what the fitted picture's snapshot covers)."""
        picture = self.viewer.picture
        snapshot = Gtk.Snapshot()
        Gtk.Picture.do_snapshot(picture, snapshot)
        node = snapshot.to_node()
        bounds = node.get_bounds() if node is not None else None
        return (round(bounds.get_width()), round(bounds.get_height())) if bounds is not None else (0, 0)

    def showing(self, title: str, size: tuple[int, int]) -> bool:
        return self.name() == title and self.size() == size and self.viewer.picture.get_width() > 0

    def run(self) -> int:
        self.app.connect_after("open", lambda *_: self.started() if not self.first else None)
        GLib.timeout_add_seconds(SCENARIO_LIMIT_S, self.overdue)
        status = self.app.run([sys.argv[0], Gio.File.new_for_path(str(self.folder / ORDER[0])).get_uri()])
        if self.second is not None and self.second.poll() is None:
            self.second.kill()
            self.second.wait()
        report("Esc closes the last window, and the viewer ends", holds=status == 0 and not self.app.viewers)
        return 0

    def overdue(self) -> bool:
        report("the scenario finished in time", holds=False)
        self.app.quit()
        return False

    def started(self) -> None:
        self.first.extend(self.app.viewers)
        when(lambda: self.showing(ORDER[0], BIG), self.opened)

    def opened(self) -> None:
        v = self.viewer
        report("opens the file it was given", holds=self.name() == v.window.get_title() == ORDER[0])
        report("steps through the folder's images, in natural order", holds=[Path(p).name for p in v.images] == ORDER)
        report("shows its place and size", holds=v.subtitle.get_text() == f"1 of 4  {DOT}  2400 {TIMES} 1600")
        report("decoded off the main thread", holds=decodes == [False])
        only_next = not v.prev_button.get_sensitive() and v.next_button.get_sensitive()
        report("at the first image only next is on", holds=only_next)
        self.fitted = zoom.fitted((v.picture.get_width(), v.picture.get_height()), self.size())
        fitted_label = v.zoom_label.get_text() == zoom.label(self.fitted)
        report("opens fitted to the window", holds=v.picture.zoom is None and self.fitted < 1 and fitted_label)
        self.press(Gdk.KEY_plus)
        when(lambda: v.zoom_label.get_text() == zoom.label(self.fitted * zoom.ZOOM_STEP), self.zoomed)

    def zoomed(self) -> None:
        v = self.viewer
        report("+ zooms in one step", holds=v.picture.zoom == self.fitted * zoom.ZOOM_STEP)
        scrolls = (Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        report("a zoomed picture can be scrolled", holds=v.scroller.get_policy() == scrolls)
        self.press(Gdk.KEY_1)
        actual = v.picture.zoom == zoom.ACTUAL_SIZE
        self.press(Gdk.KEY_0)
        report("1 shows the actual size and 0 fits again", holds=actual and v.picture.zoom is None)
        self.press(Gdk.KEY_f)
        actual = v.picture.zoom == zoom.ACTUAL_SIZE
        self.press(Gdk.KEY_f)
        report("F switches between actual size and fitted", holds=actual and v.picture.zoom is None)
        for _ in range(30):
            self.press(Gdk.KEY_minus)
        report("zooming out stops at 5 %", holds=v.picture.zoom == zoom.ZOOM_MIN)
        v.scrolled(-1.0, wheel=True, ctrl=True)
        report("Ctrl+wheel zooms", holds=v.picture.zoom == zoom.ZOOM_MIN * zoom.ZOOM_STEP)
        v.scrolled(1.0, wheel=True, ctrl=False)
        report("the wheel pans a zoomed picture, it does not change images", holds=self.name() == ORDER[0])
        self.press(Gdk.KEY_0)
        self.press(Gdk.KEY_Right)
        when(lambda: self.showing(ORDER[1], SMALL), self.stepped)

    def stepped(self) -> None:
        v = self.viewer
        report("\N{RIGHTWARDS ARROW} shows the next image", holds=v.subtitle.get_text().startswith("2 of 4"))
        report("a small image is not enlarged past its actual size", holds=self.drawn() == SMALL)
        v.scrolled(1.0, wheel=True, ctrl=False)
        when(lambda: v.stack.get_visible_child_name() == window.MESSAGE_PAGE, self.unreadable)

    def unreadable(self) -> None:
        v = self.viewer
        report("the wheel steps through a fitted folder", holds=self.name() == ORDER[2])
        said = v.message.get_text().startswith(f"{window.CANNOT_SHOW}\n") and v.subtitle.get_text() == "3 of 4"
        report("a file that cannot be read says so", holds=said)
        narrow = v.window.measure(Gtk.Orientation.HORIZONTAL, -1)[0] <= window.DEFAULT_WIDTH
        report("its message wraps instead of widening the window", holds=narrow)
        self.press(Gdk.KEY_End)
        when(lambda: self.showing(ORDER[3], PORTRAIT), self.last)

    def last(self) -> None:
        v = self.viewer
        report("End shows the last image, and next is off", holds=not v.next_button.get_sensitive())
        report("photos are shown the right way up", holds=v.subtitle.get_text().endswith(f"400 {TIMES} 600"))
        self.press(Gdk.KEY_r)
        when(lambda: self.size() == LANDSCAPE, self.turned)

    def turned(self) -> None:
        report("R turns the view, not the file", holds=self.viewer.subtitle.get_text().endswith(f"400 {TIMES} 600"))
        self.press(Gdk.KEY_R, SHIFT)
        when(lambda: self.size() == PORTRAIT, self.turned_back)

    def turned_back(self) -> None:
        report("Shift+R turns it back", holds=self.size() == PORTRAIT)
        self.press(Gdk.KEY_Home)
        when(lambda: self.showing(ORDER[0], BIG), self.home)

    def home(self) -> None:
        self.press(Gdk.KEY_Left)
        report("Home goes back to the first image, and \N{LEFTWARDS ARROW} stays there", holds=self.name() == ORDER[0])
        self.press(Gdk.KEY_Right)
        self.press(Gdk.KEY_r)  # before the next picture has been decoded
        when(lambda: self.showing(ORDER[1], SMALL[::-1]), self.turned_early)

    def turned_early(self) -> None:
        report("R while the next picture loads turns that picture", holds=self.showing(ORDER[1], SMALL[::-1]))
        self.press(Gdk.KEY_Home)
        when(lambda: self.showing(ORDER[0], BIG), self.hurry)

    def hurry(self) -> None:
        decodes.clear()
        for _ in range(3):
            self.press(Gdk.KEY_Right)  # quickly, one after the other
        when(lambda: self.showing(ORDER[3], PORTRAIT), self.hurried)

    def hurried(self) -> None:
        report("quick steps end on the last one asked for", holds=self.showing(ORDER[3], PORTRAIT))
        report("and are all decoded off the main thread", holds=bool(decodes) and not any(decodes))
        command = [sys.executable, "-m", "neodesk", "view", str(self.folder / ORDER[1])]
        # Not on the scenario's output: a viewer left running would hold it open.
        self.second = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # noqa: S603
        second = self.second
        when(lambda: len(self.app.viewers) == 2 and second.poll() is not None, self.handed_over)

    def handed_over(self) -> None:
        other = self.app.viewers[-1]
        handed = self.second is not None and self.second.poll() == 0
        opened = handed and other.path == str(self.folder / ORDER[1])
        report("a second neodesk view opens a window in the running viewer", holds=opened)
        other.key_pressed(Gdk.KEY_w, CTRL)
        when(lambda: len(self.app.viewers) == 1, self.closed_one)

    def closed_one(self) -> None:
        report("Ctrl+W closes that window only", holds=self.app.viewers == self.first)
        self.viewer.toggle_fullscreen()
        when(self.viewer.window.is_fullscreen, self.full)

    def full(self) -> None:
        self.press(Gdk.KEY_Escape)
        when(lambda: not self.viewer.window.is_fullscreen(), self.unfull)

    def unfull(self) -> None:
        report("Esc leaves full screen first", holds=self.viewer.window.get_visible())
        self.press(Gdk.KEY_Escape)


def main() -> int:
    folder = Path(os.environ["VIEWER_PICTURES"])
    fill(folder)
    setattr(GdkPixbuf.Pixbuf, "new_from_file", counted)  # noqa: B010 - counts the decodes the viewer makes
    return Scenario(folder).run()


if __name__ == "__main__":
    sys.exit(main())
