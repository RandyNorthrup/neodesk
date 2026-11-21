"""Drives the key OSD inside a real compositor; prints one result per line.

The OSD runs as the warm host runs it (its IPC, its stylesheet) with a private PipeWire, the mocked logind writing a
scratch light tree and a mocked MPRIS player; every key goes through ``neodesk osd <action>`` in a process of its own,
as a key binding runs it. The desktop's own tools are shadowed by stubs that fail, so a change made by shelling out
would fail here.
"""

import contextlib
import os
import shutil
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gio, GLib, Gtk  # noqa: E402

from neodesk import ipc, paths, warm  # noqa: E402
from neodesk.bar import text  # noqa: E402
from tests.ui import osd_host, osd_services  # noqa: E402
from tests.ui.test_harness import _pixel  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

CONFIG = Path(__file__).parents[1] / "fixtures" / "pipewire" / "null-sink.conf"
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
GRIM = "/usr/bin/grim"
START_S = 5.0
FRAME_MS = 300  # headless Sway draws when asked: one screenshot asks, the next one shows the frame
SCREEN_W = 1280
# desktop-osd's card: 320 px wide, 12 px from the top and right edges, up for 1.6 s after the last press.
CARD_W, MARGIN, VISIBLE_S = 320, 12, 1.6
HIDE_SLACK_S = 1.0  # a loaded machine may run the hide late; never early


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


def screenshot() -> bytes:
    return subprocess.run([GRIM, "-t", "ppm", "-"], capture_output=True, check=True).stdout  # noqa: S603


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, loop: GLib.MainLoop) -> None:
        self.loop = loop
        self.xdg = paths.resolve()
        self.lights = Path(os.environ["NEODESK_TEST_LIGHTS"])
        self.host = warm.WarmHost()
        self.osd = osd_host.create(self.host)
        self.shown_at = 0.0
        self.pressed: dict[str, ipc.JsonValue] = {}  # the card right after the last key was handled
        request = self.osd.request

        def timed(args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
            result = request(args)
            self.shown_at = time.monotonic()
            self.pressed = self.card()
            return result

        self.host.handlers["osd"] = timed
        self.finished: list[tuple[str, int]] = []
        self.serving = contextlib.ExitStack()
        self.watch = 0

    # Helpers ----------------------------------------------------------------------------------------------------

    def press(self, *keys: str, then: Callable[[], None]) -> None:
        """Run ``neodesk osd <key>`` for each key, one after the other, then ``then``."""
        remaining = list(keys)

        def run_next() -> None:
            if not remaining:
                then()
                return
            action = remaining.pop(0)
            process = Gio.Subprocess.new(
                [sys.executable, "-m", "neodesk", "osd", action], Gio.SubprocessFlags.STDERR_PIPE
            )

            def done(proc: Gio.Subprocess, result: Gio.AsyncResult) -> None:
                proc.wait_finish(result)
                self.finished.append((action, proc.get_exit_status()))
                run_next()

            process.wait_async(None, done)

        run_next()

    def card(self) -> dict[str, ipc.JsonValue]:
        found = osd_host.state(self.osd)
        assert isinstance(found, dict)
        return found

    def showed(self, **expected: object) -> bool:
        """Whether the last key put this card on screen.

        Checked when the key was handled: on a loaded machine the command may take longer than the card's time to
        report that it finished.
        """
        card = self.pressed
        return bool(card.get("visible")) and all(card.get(key) == value for key, value in expected.items())

    def volume(self) -> text.VolumeState | None:
        return self.osd.output.state

    def last_ok(self, count: int = 1) -> bool:
        return len(self.finished) >= count and all(status == 0 for _a, status in self.finished[-count:])

    # Steps ------------------------------------------------------------------------------------------------------

    def start(self) -> bool:
        listener = self.serving.enter_context(ipc.listening(self.xdg.socket(warm.SOCKET_NAME)))
        self.watch = GLib.io_add_watch(
            GLib.IOChannel.unix_new(listener.fileno()),
            GLib.PRIORITY_DEFAULT,
            GLib.IOCondition.IN,
            lambda *_: self.host.serve_connection(listener),
        )
        when(lambda: self.volume() is not None, self.ready)
        return False

    def ready(self) -> None:
        sink = self.osd.output.default("Audio/Sink")
        assert sink is not None
        self.osd.output.set_volume(sink.id, 40)
        say("the card starts hidden", not self.card()["visible"])
        when(lambda: self.volume() == text.VolumeState(40, muted=False), lambda: self.press("volume-up", then=self.up))

    def up(self) -> None:
        when(lambda: self.volume() == text.VolumeState(45, muted=False), self.raised)

    def raised(self) -> None:
        say("volume up makes the change through WirePlumber", self.volume() == text.VolumeState(45, muted=False))
        say(
            "the card shows the new volume and the output",
            self.last_ok()
            and self.showed(
                icon="audio-volume-medium-symbolic", title="Volume", value="45%", detail="Test sink", fraction=0.45
            ),
        )
        self.osd.handle("show-volume")  # in this process: the screenshots are taken while it is surely up
        screenshot()  # asks headless Sway for a frame
        GLib.timeout_add(FRAME_MS, self.on_screen)

    def on_screen(self) -> bool:
        shot = screenshot()
        left, right = SCREEN_W - MARGIN - CARD_W, SCREEN_W - MARGIN - 1
        middle = MARGIN + 30
        say(
            "it is drawn 12 px from the top and right edges, 320 px wide",
            _pixel(shot, left - 2, middle) == (0, 0, 0)
            and _pixel(shot, left + 1, middle) != (0, 0, 0)
            and _pixel(shot, right, middle) != (0, 0, 0)
            and _pixel(shot, right + 2, middle) == (0, 0, 0)
            and _pixel(shot, SCREEN_W - 160, MARGIN - 2) == (0, 0, 0)
            and _pixel(shot, SCREEN_W - 160, MARGIN + 1) != (0, 0, 0),
        )
        self.press("volume-up", "volume-up", "volume-up", then=self.repeated)
        return False

    def repeated(self) -> None:
        say("repeated presses update the card", self.last_ok(3) and self.showed(value="60%", fraction=0.6))
        when(lambda: self.volume() == text.VolumeState(60, muted=False), self.held)

    def held(self) -> None:
        say("and each one changes the volume", self.volume() == text.VolumeState(60, muted=False))
        self.press("mute", then=self.muted)

    def muted(self) -> None:
        when(lambda: self.volume() == text.VolumeState(60, muted=True), self.muted_checked)

    def muted_checked(self) -> None:
        say(
            "mute mutes the output and dims the card",
            self.volume() == text.VolumeState(60, muted=True)
            and self.showed(icon="audio-volume-muted-symbolic", value="Muted", dimmed=True),
        )
        self.press("mute", then=lambda: when(lambda: self.volume() == text.VolumeState(60, muted=False), self.unmuted))

    def unmuted(self) -> None:
        say("a second press unmutes it", self.showed(value="60%", dimmed=False))
        self.press("brightness-up", then=self.brighter)

    def brighter(self) -> None:
        say(
            "brightness up asks logind for the next step and shows it",
            self.last_ok()
            and osd_services.brightness_calls()[-1] == ("backlight", "acpi_video0", 44)
            and self.showed(icon="display-brightness-symbolic", title="Brightness", value="55%", detail=None),
        )
        osd_services.light_tree(self.lights, 5, 51)
        self.press("brightness-down", "brightness-down", then=self.darkest)

    def darkest(self) -> None:
        calls = osd_services.brightness_calls()
        say(
            "the screen stops at its floor, never dark",
            self.last_ok(2)
            and calls[-1] == ("backlight", "acpi_video0", 2)
            and calls.count(("backlight", "acpi_video0", 2)) == 1
            and self.showed(value="2%"),
        )
        self.press("kbd-down", then=self.keyboard_off)

    def keyboard_off(self) -> None:
        say(
            "the keyboard backlight goes off, dimmed",
            self.last_ok()
            and osd_services.level(self.lights, osd_services.KEYBOARD) == 0
            and self.showed(title="Keyboard backlight", value="Off", fraction=0.0, dimmed=True),
        )
        self.press("media-play-pause", then=self.paused)

    def paused(self) -> None:
        say(
            "play/pause pauses the player and shows it",
            self.last_ok()
            and osd_services.player_status() == "Paused"
            and self.showed(
                icon="media-playback-pause-symbolic",
                title="First song",
                value="Paused",
                detail="Test Artist · Test Player",
                fraction=None,
                dimmed=True,
            ),
        )
        self.press("media-next", then=lambda: when(lambda: self.showed(title="Second song"), self.next_track))

    def next_track(self) -> None:
        say(
            "next shows the new track with the skip arrow",
            self.showed(icon="media-skip-forward-symbolic", title="Second song"),
        )
        when(lambda: not self.card()["visible"], self.hidden)

    def hidden(self) -> None:
        after = time.monotonic() - self.shown_at
        say(
            "the card goes 1.6 s after the last press",
            VISIBLE_S <= after < VISIBLE_S + HIDE_SLACK_S,
        )
        GLib.source_remove(self.watch)
        self.serving.close()  # the host stops: the keys must keep working
        self.press("volume-down", "media-play-pause", then=self.without_host)

    def without_host(self) -> None:
        say("without the host the command still succeeds", self.last_ok(2))
        say("and plays the player again", osd_services.player_status() == "Playing")
        when(lambda: self.volume() == text.VolumeState(55, muted=False), self.lowered)

    def lowered(self) -> None:
        say("and lowers the volume itself", self.volume() == text.VolumeState(55, muted=False))
        say("without a card", not self.card()["visible"])
        self.loop.quit()


def main() -> int:
    daemon = start_pipewire()
    Gtk.init()
    loop = GLib.MainLoop()
    scenario = Scenario(loop)
    GLib.timeout_add(100, scenario.start)
    GLib.timeout_add_seconds(60, loop.quit)
    loop.run()
    daemon.terminate()
    daemon.wait(timeout=5)
    return 0


if __name__ == "__main__":
    sys.exit(main())
