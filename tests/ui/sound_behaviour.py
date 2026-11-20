"""Drives the sound flyout (with a private PipeWire) inside a real compositor; prints one result per line."""

import os
import shutil
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import audio, bars, text, window  # noqa: E402
from neodesk.bar.flyouts import frame, sound  # noqa: E402

CONFIG = Path(__file__).parents[1] / "fixtures" / "pipewire" / "null-sink.conf"
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
PW_METADATA = shutil.which("pw-metadata") or "/usr/bin/pw-metadata"
STEP_MS = 400
START_S = 5.0


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


def start_pipewire() -> subprocess.Popen[bytes]:
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    daemon = subprocess.Popen(  # noqa: S603 - the system's pipewire with the test's config
        [PIPEWIRE, "-c", str(CONFIG)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    deadline = time.monotonic() + START_S
    while not (runtime / "pipewire-0").exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    return daemon


def rows(menu: frame.Menu) -> list[frame.MenuRow]:
    found, index = [], 0
    while (row := menu.listbox.get_row_at_index(index)) is not None:
        if isinstance(row, frame.MenuRow) and row.get_child_visible():
            found.append(row)
        index += 1
    return found


def names(menu: frame.Menu) -> list[str]:
    return [row.item.cells.get("name", row.item.cells.get("label", "")) for row in rows(menu)]


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, display: Gdk.Display, output: audio.Audio, loop: GLib.MainLoop) -> None:
        self.display, self.output, self.loop = display, output, loop
        monitor = display.get_monitors().get_item(0)
        assert isinstance(monitor, Gdk.Monitor)
        self.anchor = frame.Anchor(monitor, 900, 60, 1280)
        self.flyout: sound.SoundFlyout | None = None

    @property
    def menu(self) -> frame.Menu:
        assert self.flyout is not None
        return self.flyout.menu

    def reopen(self) -> None:
        self.flyout = sound.SoundFlyout(self.output, self.anchor)
        self.flyout.open()

    def then(self, step: Callable[[], None]) -> None:
        def run() -> bool:
            step()
            return False

        GLib.timeout_add(STEP_MS, run)

    def ready(self) -> bool:
        if len(self.output.devices) < 3 or not all(d.volume for d in self.output.devices.values()):
            return True
        self.reopen()
        self.then(self.opened)
        return False

    def opened(self) -> None:
        menu = self.menu
        say("the flyout opens under its item", menu.is_open and len(menu.flyout.windows) == 2)
        say(
            "outputs, inputs and actions are listed",
            names(menu) == ["Test sink", "Second test sink", "Test microphone", "Mute output", "Mute microphone"],
        )
        selected = menu.listbox.get_selected_row()
        say(
            "it starts on the current output",
            isinstance(selected, frame.MenuRow) and selected.item.active and selected.item.cells["name"] == "Test sink",
        )
        say("the sliders show the defaults' volumes", [c.value for c, _s, _l in menu.sliders] == [100, 100])
        menu.search.set_text("second")
        self.then(self.searched)

    def searched(self) -> None:
        say("typing filters the rows", names(self.menu) == ["Second test sink"])
        self.menu.search.emit("activate")
        self.then(self.chosen)

    def chosen(self) -> None:
        configured = subprocess.run(  # noqa: S603 - pw-metadata against the test's own PipeWire
            [PW_METADATA, "-n", "default"], capture_output=True, text=True, timeout=5, check=False
        ).stdout
        say("choosing a row closes the flyout", not self.menu.is_open)
        say("and makes that output the default", '"name": "test-sink-2"' in configured)
        self.reopen()
        self.then(self.slid)

    def slid(self) -> None:
        _control, slider, value_label = self.menu.sliders[0]
        slider.set_value(30)
        say("dragging the output slider sets its volume", value_label.get_label() == "30%")
        self.then(self.set_at_once)

    def set_at_once(self) -> None:
        default = self.output.default(audio.SINK)
        say("at once", default is not None and default.volume == text.VolumeState(30, muted=False))
        microphone = self.output.default(audio.SOURCE)
        assert microphone is not None
        self.output.set_volume(microphone.id, 55)  # changed elsewhere while the flyout is open
        self.then(self.followed)

    def followed(self) -> None:
        menu = self.menu
        cells = next(r.item.cells for r in rows(menu) if r.item.cells.get("name") == "Test microphone")
        say(
            "an open flyout follows changes made elsewhere",
            cells["volume"] == "55%" and [c.value for c, _s, _l in menu.sliders][1] == 55,
        )
        popup = menu.flyout.windows[-1]
        keys = next(c for c in popup.observe_controllers() if c.get_name() == frame.KEYS_CONTROLLER)
        keys.emit("key-pressed", Gdk.KEY_Escape, 0, Gdk.ModifierType(0))
        say("Esc closes it", not menu.is_open)
        say("and it stops following the devices", len(self.output.listeners) == 1)
        self.reopen()
        self.then(self.clicked_away)

    def clicked_away(self) -> None:
        catcher = self.menu.flyout.windows[0]
        click = next(c for c in catcher.observe_controllers() if isinstance(c, Gtk.GestureClick))
        click.emit("pressed", 1, 5.0, 5.0)
        say("a click anywhere else closes it", not self.menu.is_open)
        self.from_the_bar()

    def from_the_bar(self) -> None:
        ran: list[str] = []
        manager = bars.Bars(config.BarConfig(), self.display, bars.Feeds(None, None, None, None, None), Path.home())
        manager.volume = self.output
        manager.show()
        bar = next(iter(manager.bars.values()))
        bar._clicked("volume", bar.items["volume"], window.LEFT_BUTTON)
        opened = manager.flyout is not None and manager.flyout.menu.is_open
        say("the volume item opens the built-in flyout", opened)
        if manager.flyout is not None:
            manager.flyout.menu.close()
        bar._clicked("battery", bar.items["battery"], window.LEFT_BUTTON)
        say(
            "the battery item opens the built-in power flyout",
            manager.flyout is not None and manager.flyout.menu.is_open and manager.flyout.menu.spec.title == "Power",
        )
        if manager.flyout is not None:
            manager.flyout.menu.close()
        bar.commands = window.Commands(left={"volume": "pavucontrol"}, right={})
        bar.run = lambda command, _anchor: ran.append(command)
        bar._clicked("volume", bar.items["volume"], window.LEFT_BUTTON)
        say("a configured command takes its place", ran == ["pavucontrol"])
        self.loop.quit()


def main() -> int:
    daemon = start_pipewire()
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    window.install_css(display)
    loop = GLib.MainLoop()
    scenario = Scenario(display, audio.Audio(lambda: None), loop)
    GLib.timeout_add(100, scenario.ready)
    GLib.timeout_add_seconds(30, loop.quit)
    loop.run()
    daemon.terminate()
    daemon.wait(timeout=5)
    return 0


if __name__ == "__main__":
    sys.exit(main())
