"""Drives the window switcher inside a real compositor and prints one result per line.

The windows come from a fake compositor backend; captures from a fake grim.
"""

import os
import subprocess
import sys
import threading
from typing import override

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GdkPixbuf, GLib, Gtk  # noqa: E402

from neodesk.compositor.base import Backend, CompositorError, Mode, Monitor, Window  # noqa: E402
from neodesk.switcher import model, window  # noqa: E402
from neodesk.theme import model as themes  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui import scratch_home  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

NONE = Gdk.ModifierType(0)
GRIM = "/usr/bin/grim"
CARET_RGB = (0xB7, 0x6E, 0x79)  # the search box's caret-color
CARET_MIN_PX = 14  # a caret runs the text's height; the magnifier icon's strokes are much shorter
CARET_START, CARET_END = 28, 36  # inside the box: past the magnifier icon, short of the clear button
CARET_SETTLE_MS = 500
CTRL = Gdk.ModifierType.CONTROL_MASK
PREVIEW_S = 0.6
WINDOWS = [  # most recently focused first
    Window("0x10", "id-browser", "test-browser", "test-browser", "Example page", "1"),
    Window("0x20", "id-calc", "", "test-calculator", "Calculator", "2"),
    Window("0x30", "", "NotesApp", "NotesApp", "draft.txt", "4"),  # no id: it keeps its icon
    Window("0x40", "id-other", "unknown-tool", "unknown-tool", "Tool", "3"),
    Window("0x50", "id-hidden", "test-browser", "test-browser", "Hidden page", "special:minimized"),  # in the dock
    Window("0x60", "id-gba", "io.mgba.mGBA", "io.mgba.mGBA", "Secret game", "special:gba"),  # the Super+G overlay
]
# Owner, 2026-11-29: a window on a special workspace (minimised, or the owner's overlay) is shown as open nowhere.
OPEN = WINDOWS[:4]


def ppm(rgb: tuple[int, int, int], width: int = 64, height: int = 40) -> bytes:
    return f"P6\n{width} {height}\n255\n".encode() + bytes(rgb) * (width * height)


class FakeCompositor(Backend):
    """Hands out WINDOWS and records which one is focused."""

    def __init__(self) -> None:
        self.focused: list[str] = []
        self.failing = False

    @override
    def monitors(self) -> list[Monitor]:
        return [Monitor("HEADLESS-1", "", Mode(1280, 800, 60.0), (), 0, 0, 1.0, 0, True, True, False, None)]

    @override
    def windows(self) -> list[Window]:
        if self.failing:
            msg = "Hyprland is not answering"
            raise CompositorError(msg)
        return list(WINDOWS)

    @override
    def focus_window(self, window: Window) -> None:
        self.focused.append(window.address)

    @override
    def exit_session(self) -> None:
        msg = "the switcher never ends the session"
        raise AssertionError(msg)


class Scenario:
    """The steps, each run once what it checks is ready."""

    def __init__(self) -> None:
        Gtk.init()
        style.Stylesheet(themes.builtin("rose-gold"))
        self.dirs = scratch_home.test_dirs()
        self.compositor = FakeCompositor()
        self.captured_on: list[bool] = []
        self.switcher = window.Switcher(self.compositor, self.dirs.state_dir, capture=self.capture)
        self.loop = GLib.MainLoop()
        self.keys = Gtk.EventControllerKey()

    def capture(self, stable_id: str) -> bytes | None:
        self.captured_on.append(threading.current_thread() is not threading.main_thread())
        return None if stable_id == "id-other" else ppm((200, 30, 40))  # grim fails for one window

    @staticmethod
    def say(label: str, ok: object) -> None:
        print(f"{label}: {bool(ok)}", flush=True)

    def press(self, keyval: int, state: Gdk.ModifierType = NONE) -> None:
        self.switcher._key_pressed(self.keys, keyval, 0, state)

    def selected(self) -> str:
        return self.switcher.selected.title if self.switcher.selected is not None else ""

    def showing(self, address: str) -> bool:
        stacks = self.switcher.pictures.get(address, [])
        return bool(stacks) and all(s.get_visible_child_name() == "shot" for s, _p in stacks)

    def run(self) -> None:
        GLib.idle_add(self.step_open)
        self.loop.run()

    def step_open(self) -> bool:
        self.say("opens", self.switcher.toggle())
        self.say(
            "every open window, most recent first",
            [e.title for e in self.switcher.entries] == [w.title for w in OPEN],
        )
        names = [e.app_name for e in self.switcher.entries]
        self.say("named after their apps", names == ["Test Browser", "Calculator", "Notes", "unknown-tool"])
        self.say("the previous window starts selected", self.selected() == "Calculator")
        self.say("grid the first time", self.switcher.view is model.View.GRID and len(self.switcher.items) == len(OPEN))
        badges = [e.workspace for e in self.switcher.entries]
        self.say("workspace badges", badges == ["1", "2", "4", "3"])
        when(self.switcher.window.is_active, self.step_caret)
        return False

    def step_caret(self) -> None:
        self.say("it takes the keyboard", self.switcher.window.is_active())
        # The frame after the window became active, not the one before it.
        GLib.timeout_add(CARET_SETTLE_MS, self.step_caret_shown)

    def step_caret_shown(self) -> bool:
        self.say("the search box shows its caret at once", self.caret_shown())
        when(lambda: self.showing("0x10") and self.showing("0x20"), self.step_captured)
        return False

    def caret_shown(self) -> bool:
        """Whether a full-height caret (in its rose gold colour) stands in the search box, as the original's did."""
        ok, bounds = self.switcher.search.compute_bounds(self.switcher.window)
        if not ok:
            return False
        shot = self.dirs.home / "caret.png"
        subprocess.run([GRIM, str(shot)], check=True)  # noqa: S603 - the test's own Sway
        picture = GdkPixbuf.Pixbuf.new_from_file(str(shot))
        if picture is None:
            return False
        x0, y0 = int(bounds.get_x()) + CARET_START, int(bounds.get_y()) + 2
        x1, y1 = int(bounds.get_x() + bounds.get_width()) - CARET_END, int(bounds.get_y() + bounds.get_height()) - 2
        pixels, stride, channels = picture.get_pixels(), picture.get_rowstride(), picture.get_n_channels()

        def caret(x: int, y: int) -> bool:
            at = y * stride + x * channels
            return tuple(pixels[at : at + 3]) == CARET_RGB

        return any(sum(caret(x, y) for y in range(y0, y1)) >= CARET_MIN_PX for x in range(x0, x1))

    def step_captured(self) -> None:
        self.say(
            "thumbnails fill in from worker threads",
            self.showing("0x10") and self.showing("0x20") and all(self.captured_on),
        )
        self.say("captured once per window with an id", len(self.captured_on) == 3)
        self.say("no id or a failed capture keeps the icon", not self.showing("0x30") and not self.showing("0x40"))
        card = self.switcher.items["0x20"]
        when(lambda: card.get_width() > 0, self.step_pointer)

    def step_pointer(self) -> None:
        card = self.switcher.items["0x20"]
        ok, bounds = card.compute_bounds(self.switcher.window)
        centre = (bounds.get_x() + bounds.get_width() / 2, bounds.get_y() + bounds.get_height() / 2)
        self.say("a click on a window is not on the background", ok and not self.switcher._on_background(*centre))
        self.say(
            "a click beside the windows closes", self.switcher._on_background(5, self.switcher.window.get_height() - 5)
        )
        ok, bounds = self.switcher.search.compute_bounds(self.switcher.window)
        self.say(
            "the search box is not the background",
            ok and not self.switcher._on_background(bounds.get_x() + 5, bounds.get_y() + 5),
        )
        self.press(Gdk.KEY_Right)
        self.say("right moves along", self.selected() == "draft.txt")
        self.press(Gdk.KEY_Tab)
        self.press(Gdk.KEY_Tab)
        self.say("tab moves and wraps", self.selected() == "Example page")
        self.press(Gdk.KEY_ISO_Left_Tab)
        self.say("shift+tab moves back", self.selected() == "Tool")
        self.press(Gdk.KEY_2, CTRL)
        saved = (self.dirs.state_dir / model.VIEW_FILE).read_text(encoding="utf-8")
        self.say("ctrl+2 shows the list and remembers it", self.switcher.view is model.View.LIST and saved == "list")
        self.say("the selection stays", "selected" in self.switcher.items["0x40"].get_css_classes())
        self.press(Gdk.KEY_3, CTRL)
        preview = self.switcher.preview_box
        self.say("ctrl+3 shows the gallery", self.switcher.view is model.View.GALLERY and preview is not None)
        self.switcher.select(self.switcher.entries[0])
        label = preview.get_last_child() if preview is not None else None
        self.say("its preview follows the selection", isinstance(label, Gtk.Box) and _texts(label)[0] == "Test Browser")
        self.press(Gdk.KEY_1, CTRL)
        self.switcher.search.set_text("calc")
        when(lambda: [e.title for e in self.switcher.shown] == ["Calculator"], self.step_filtered)

    def step_filtered(self) -> None:
        self.say(
            "typing filters",
            [e.title for e in self.switcher.shown] == ["Calculator"] and self.selected() == "Calculator",
        )
        self.press(Gdk.KEY_Return)
        self.say(
            "enter closes and focuses the window", not self.switcher.is_open and self.compositor.focused == ["0x20"]
        )
        self.say("opening again remembers the view", self.switcher.toggle() and self.switcher.view is model.View.GRID)
        self.say(
            "with the filter cleared",
            self.switcher.search.get_text() == "" and len(self.switcher.shown) == len(OPEN),
        )
        self.press(Gdk.KEY_Escape)
        self.say("esc closes without switching", not self.switcher.is_open and self.compositor.focused == ["0x20"])
        self.switcher.close(self.switcher.entries[0])  # a click that lands once it is closed: it must choose nothing
        self.say(
            "the key again closes",
            self.switcher.toggle() and not self.switcher.toggle() and self.compositor.focused == ["0x20"],
        )
        self.switcher.toggle()
        self.press(Gdk.KEY_LaunchA)
        self.say("the Mission Control key inside closes it", not self.switcher.is_open)
        self.say(
            "a preview opens",
            self.switcher.toggle(model.View.LIST, PREVIEW_S) and self.switcher.view is model.View.LIST,
        )
        self.press(Gdk.KEY_3, CTRL)
        saved = (self.dirs.state_dir / model.VIEW_FILE).read_text(encoding="utf-8")
        self.say("a preview does not change the remembered view", saved == "grid")
        when(lambda: not self.switcher.is_open, self.step_preview_over)

    def step_preview_over(self) -> None:
        self.say("a preview closes by itself", not self.switcher.is_open and self.compositor.focused == ["0x20"])
        self.compositor.failing = True
        self.switcher.toggle()
        empty = self.switcher.content.get_first_child()
        text = empty.get_label() if isinstance(empty, Gtk.Label) else ""
        self.say(
            "a compositor failure is shown, not an empty list",
            text.startswith(window.NO_LIST) and "answering" in text,
        )
        self.switcher.toggle()
        self.loop.quit()


def main() -> int:
    Scenario().run()
    return 0


def _texts(box: Gtk.Widget) -> list[str]:
    found: list[str] = []
    child = box.get_first_child()
    while child is not None:
        if isinstance(child, Gtk.Label):
            found.append(child.get_label())
        found += _texts(child)
        child = child.get_next_sibling()
    return found


if __name__ == "__main__":
    os.environ.setdefault("NEODESK_TEST", "1")
    sys.exit(main())
