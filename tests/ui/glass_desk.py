# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The whole desktop on the owner's compositor over a light, detailed wallpaper, for the glass audit.

``desk`` starts a nested Hyprland (``tests/ui/hyprland_nest.py``: the owner's blur, scale 2), the native desktop
process and the native bar on the services a test gives (mocked D-Bus services, a private PipeWire), a private
accessibility bus, the test keyboard and pointer, and a test window to switch to. ``Desk.audit`` photographs the
state on screen over the test pattern, white and black and judges it (``tests/ui/glass.py``) against the resting
desktop photographed the same way at the start.

The test pattern is the owner's report of 2026-11-23 drawn again: 16 px light-blue checks, black text
"THE QUICK BROWN FOX 0123456789" every 48 px and red vertical lines every 128 px (logical pixels), on white.
"""

import contextlib
import functools
import json
import os
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

import cairo

from tests import cargo_target
from tests.ui import glass
from tests.ui.hyprland_nest import SCALE, SCREEN, Nest, nested_hyprland
from tests.ui.shell_driver import APPS, BUS_LAUNCHER, REGISTRY, decode_ppm, wait_for

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

HERE = Path(__file__).parent
TARGET = cargo_target.debug()
SHELL, BAR, COMMAND = TARGET / "neodesk-shell", TARGET / "neodesk-bar", TARGET / "neodesk"
INPUT = TARGET / "examples" / "test_input"
BUILD_ENV = dict(os.environ)  # read at import, before tests point HOME at a temporary folder (rustup reads it)
BUILD_TIMEOUT_S = 900
NO_SYSTEM_BUS = "unix:path=/nonexistent/neodesk-test-system-bus"
START_S = 30.0  # a ceiling against a hang (the first frames compile GTK's shaders)
SETTLE_S = 0.25
SETTLE_TRIES = 40
REQUEST_S = 10.0
# The test pattern, in logical pixels.
CHECK, TEXT_EVERY, LINE_EVERY, LINE_WIDTH, TEXT_SIZE = 16, 48, 128, 1.5, 14
TEXT = "THE QUICK BROWN FOX 0123456789 "
LIGHT_BLUE = (0.86, 0.90, 0.97)
RED = (0.85, 0.0, 0.0)
EXTRA_APPS = 26  # with the fixture apps, All applications has more than four rows, as the owner's has
BASE_CONFIG = """[appearance]
animations = "off"
{appearance}
[search]
web_suggestions = false
browser_history = false

[bar]
enabled = true

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]

"""
WALLPAPERS = {
    "pattern": '[wallpaper]\nmode = "image"\nimage = "{pattern}"\n',
    "white": '[wallpaper]\nmode = "colour"\ncolour = "#ffffff"\n',
    "black": '[wallpaper]\nmode = "colour"\ncolour = "#000000"\n',
}
# Where the wallpaper is sure to show through whatever is open (the bottom-left corner, under any dimming): a
# wallpaper change is on screen once this region has changed and holds still.
PROBE = (0, SCREEN[1] - 24, 24, 24)
TEST_WINDOW = """
import sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk
app = Gtk.Application(application_id="org.neodesk.GlassTestWindow")
def show(app):
    window = Gtk.ApplicationWindow(application=app, title="Glass test window")
    window.set_child(Gtk.Label(label="A window to switch to"))
    window.present()
    print("ready", flush=True)
app.connect("activate", show)
app.run([])
"""
# The window to switch to waits on workspace 2: on the workspace shown, the wallpaper stays bare.
WINDOW_RULE = (
    'hl.window_rule({ name = "glass-test-window", match = { class = "^org\\\\.neodesk\\\\.GlassTestWindow$" },'
    ' workspace = "2 silent" })\n'
)
TEST_APP = """[Desktop Entry]
Type=Application
Name=Test App {number:02d}
Exec=true
Icon=application-x-executable
Categories=Utility;
"""


@functools.cache
def tool() -> Path:
    """The measuring tool (``crates/neodesk-test-glass``), built (up to date: a second)."""
    subprocess.run(
        ["cargo", "build", "--quiet", "--locked", "-p", "neodesk-test-glass", "--examples"],  # noqa: S607
        cwd=cargo_target.ROOT,
        env=BUILD_ENV,
        check=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return TARGET / "examples" / "glass_measure"


def pattern(path: Path) -> None:
    """Draw the test pattern at the output's full resolution."""
    width, height = SCREEN[0] * SCALE, SCREEN[1] * SCALE
    surface = cairo.ImageSurface(cairo.FORMAT_RGB24, width, height)
    context = cairo.Context(surface)
    context.scale(SCALE, SCALE)
    context.set_source_rgb(1, 1, 1)
    context.paint()
    context.set_source_rgb(*LIGHT_BLUE)
    for y in range(0, SCREEN[1], CHECK):
        for x in range(0, SCREEN[0], CHECK):
            if (x // CHECK + y // CHECK) % 2 == 0:
                context.rectangle(x, y, CHECK, CHECK)
    context.fill()
    context.set_source_rgb(0, 0, 0)
    context.select_font_face("sans")
    context.set_font_size(TEXT_SIZE)
    for y in range(TEXT_EVERY // 2, SCREEN[1], TEXT_EVERY):
        context.move_to(0, y)
        context.show_text(TEXT * (SCREEN[0] // (TEXT_SIZE * 4)))
    context.set_source_rgb(*RED)
    for x in range(LINE_EVERY // 2, SCREEN[0], LINE_EVERY):
        context.rectangle(x, 0, LINE_WIDTH, SCREEN[1])
    context.fill()
    surface.write_to_png(str(path))


type Reopen = tuple[Callable[[], None], Callable[[], None]]  # close a state, and open it again


@dataclass
class Audit:
    """One state's verdict and the layer surfaces mapped while it was photographed."""

    name: str
    verdict: glass.Verdict
    layers: list[str]


@dataclass
class Desk:
    """The running desktop and the hands and eyes to drive and judge it."""

    nest: Nest
    env: dict[str, str]
    work: Path
    config: Path
    pattern: Path
    shell: subprocess.Popen[str]
    bar: subprocess.Popen[str]
    input: subprocess.Popen[str]
    helpers: list[subprocess.Popen[Any]] = field(default_factory=list)
    rest: tuple[Path, Path, Path] | None = None
    shown: str = "pattern"
    audits: list[Audit] = field(default_factory=list)
    appearance: str = ""  # more of the [appearance] table (glass_blur = 0), kept in every wallpaper's file

    # Hands ----------------------------------------------------------------------------------------------------------

    def neodesk(self, *words: str) -> None:
        """A request to the desktop process, as a key binding sends it."""
        subprocess.run([str(COMMAND), *words], env=self.env, check=True, capture_output=True, timeout=REQUEST_S)  # noqa: S603

    def _input(self, line: str) -> None:
        assert self.input.stdin is not None
        assert self.input.stdout is not None
        self.input.stdin.write(line + "\n")
        self.input.stdin.flush()
        answer = self.input.stdout.readline().strip()
        assert answer == "ok", f"the test input could not do {line!r}: {answer!r}"

    def pointer(self, x: float, y: float) -> None:
        """Move the pointer to (x, y) on the screen (logical pixels), in two steps as a hand does."""
        self._input(f"move {round(x) - 1} {round(y)}")
        self._input(f"move {round(x)} {round(y)}")

    def click(self, x: float, y: float, button: str = "left") -> None:
        """Click at (x, y)."""
        self.pointer(x, y)
        self._input(f"press {button}")
        self._input(f"release {button}")

    def key(self, name: str, modifier: str = "") -> None:
        """Press a key by name (Escape, Return, Down…), with ctrl or shift when ``modifier`` says so."""
        self._input(f"{modifier or 'key'} {name}")

    def type(self, text: str) -> None:
        """Type ``text``."""
        self._input(f"type {text}")

    # Eyes -----------------------------------------------------------------------------------------------------------

    def layers(self) -> list[str]:
        """The namespaces of the mapped layer surfaces."""
        return [found[0] for found in self.nest.layers()]

    def layer(self, namespace: str) -> tuple[int, int, int, int] | None:
        """Where the layer surface ``namespace`` is (logical pixels), or None."""
        return next(((f[1], f[2], f[3], f[4]) for f in self.nest.layers() if f[0] == namespace), None)

    def nodes(self, process: subprocess.Popen[str]) -> list[dict[str, object]]:
        """``process``'s accessibility tree (atspi_dump.py's nodes)."""
        done = subprocess.run(  # noqa: S603 - our interpreter and our own probe
            [sys.executable, str(HERE / "atspi_dump.py"), str(process.pid)],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=REQUEST_S * 3,
            check=False,
        )
        return [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]

    def find(self, process: subprocess.Popen[str], role: str, name: str) -> dict[str, object] | None:
        """The first showing node of ``role`` whose name starts with ``name``."""
        return next(
            (
                n
                for n in self.nodes(process)
                if n.get("role") == role and str(n.get("name", "")).startswith(name) and n.get("showing")
            ),
            None,
        )

    def _probe(self) -> bytes:
        shot = decode_ppm(self.nest.screenshot())
        x, y, w, h = (v * SCALE for v in PROBE)
        return b"".join(
            shot.pixels[((y + row) * shot.width + x) * 3 : ((y + row) * shot.width + x + w) * 3] for row in range(h)
        )

    def wallpaper(self, kind: str) -> None:
        """Show the ``kind`` wallpaper (pattern, white or black) and wait until it is on screen and still."""
        if kind == self.shown:
            return
        before = self._probe()
        text = BASE_CONFIG.format(appearance=self.appearance) + WALLPAPERS[kind].format(pattern=self.pattern)
        temporary = self.config.with_suffix(".tmp")
        temporary.write_text(text, encoding="utf-8")
        temporary.replace(self.config)  # as NeoDesk saves it: a finished copy renamed over the file
        self.shown = kind
        last = before
        for _ in range(SETTLE_TRIES):
            time.sleep(SETTLE_S)
            now = self._probe()
            if now != before and now == last:
                return
            last = now
        msg = f"the {kind} wallpaper did not settle on screen"
        raise AssertionError(msg)

    def settled(self) -> None:
        """Wait until two screenshots in a row are the same (the state has finished drawing)."""
        last = self.nest.screenshot()
        for _ in range(SETTLE_TRIES):
            time.sleep(SETTLE_S)
            now = self.nest.screenshot()
            if now == last:
                return
            last = now

    def capture(
        self, name: str, keep: Callable[[], None] | None = None, reopen: Reopen | None = None
    ) -> tuple[Path, Path, Path]:
        """The screen over the pattern, white and black; ``keep`` runs before each (an OSD that would time out).

        A state that shows the screen frozen at its key (the screenshot overlay) never shows another wallpaper: with
        ``reopen`` (close, open) it is closed while each wallpaper is put on screen and opened again over it.
        """
        paths = []
        for kind in ("pattern", "white", "black"):
            if keep is not None:
                keep()
            self._over(kind, reopen)
            self.settled()
            path = self.work / f"{name}-{kind}.ppm"
            path.write_bytes(self.nest.screenshot())
            paths.append(path)
        self._over("pattern", reopen)
        return paths[0], paths[1], paths[2]

    def _over(self, kind: str, reopen: Reopen | None) -> None:
        """The ``kind`` wallpaper on screen (under a reopened state, with ``reopen``)."""
        if reopen is None or kind == self.shown:
            self.wallpaper(kind)
            return
        close, open_again = reopen
        close()
        self.wallpaper(kind)
        open_again()

    def exempt(self, grid: glass.Grid) -> set[tuple[int, int]]:
        """The bar's blocks and the resting orb's place: what they show is theirs."""
        found = glass.blocks_in(grid, ORB_PLACE, SCALE)
        bar = self.layer("neodesk-bar")
        if bar is not None:
            found |= glass.blocks_in(grid, bar, SCALE)
        return found

    def audit(
        self, name: str, *, dimmed: bool = False, keep: Callable[[], None] | None = None, reopen: Reopen | None = None
    ) -> Audit:
        """Photograph and judge the state on screen."""
        assert self.rest is not None, "the resting desktop is photographed first"
        self.settled()
        layers = self.layers()
        shots = self.capture(name, keep, reopen)
        grid = glass.measure(tool(), self.rest, shots)
        if dimmed:  # measured again, pixels counted as drawn on only above the dimming
            grid = glass.measure(tool(), self.rest, shots, glass.dimming_of(grid, self.exempt(grid)))
        verdict = glass.judge(grid, SCALE, self.exempt(grid), dimmed=dimmed)
        # a panel reaching over the orb (a full-width one, the switcher, covers the whole output by design)
        verdict.over_orb = [box for box in verdict.panels if _overlaps(box, RESTING_ORB) and box[2] < SCREEN[0]]
        found = Audit(name, verdict, layers)
        self.audits.append(found)
        return found


ORB_PLACE = (SCREEN[0] // 2 - 56, SCREEN[1] - 84, 112, 84)  # the orb, resting or awake (72 px), and its glow
RESTING_ORB = (SCREEN[0] // 2 - 28, SCREEN[1] - 52, 56, 52)  # the resting orb (40 px) and its glow: no panel on it


def _overlaps(a: glass.Box, b: glass.Box) -> bool:
    return a[0] < b[0] + b[2] and b[0] < a[0] + a[2] and a[1] < b[1] + b[3] and b[1] < a[1] + a[3]


def _lay_out(work: Path) -> tuple[Path, Path, Path]:
    home, data = work / "home", work / "data"
    (data / "applications").mkdir(parents=True)
    for desktop in APPS.iterdir():
        (data / "applications" / desktop.name).write_bytes(desktop.read_bytes())
    for number in range(EXTRA_APPS):
        (data / "applications" / f"test-app-{number:02d}.desktop").write_text(
            TEST_APP.format(number=number), encoding="utf-8"
        )
    config = home / ".config" / "neodesk" / "config.toml"
    config.parent.mkdir(parents=True)
    tools = work / "bin"
    tools.mkdir()
    (tools / "systemd-run").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")  # nothing is launched for real
    (tools / "systemd-run").chmod(0o755)
    return home, data, config


def _a11y(env: dict[str, str]) -> list[subprocess.Popen[bytes]]:
    bus = subprocess.Popen([BUS_LAUNCHER, "--launch-immediately"], env=env)  # noqa: S603
    time.sleep(0.5)
    return [bus, subprocess.Popen([REGISTRY], env=env)]  # noqa: S603


@contextlib.contextmanager
def desk(
    work: Path,
    services: dict[str, str],
    prepare: Callable[[Nest], list[subprocess.Popen[bytes]]],
    shell_command: list[str] | None = None,
    appearance: str = "",
) -> Iterator[Desk]:
    """The desktop on a nested Hyprland, on ``services``' buses; ``prepare`` starts what must run first (PipeWire).

    ``shell_command`` runs another desktop process in place of the native one (the Python reference);
    ``appearance`` adds lines to the config's ``[appearance]`` table.
    """
    with nested_hyprland(work, WINDOW_RULE) as nest:
        home, data, config = _lay_out(work)
        image = work / "pattern.png"
        pattern(image)
        base = BASE_CONFIG.format(appearance=appearance)
        config.write_text(base + WALLPAPERS["pattern"].format(pattern=image), encoding="utf-8")
        env = (
            nest.env
            | {
                "HOME": str(home),
                "XDG_DATA_DIRS": str(data),
                "XDG_DATA_HOME": str(data),
                "GSETTINGS_SCHEMA_DIR": "/usr/share/glib-2.0/schemas",
                "DBUS_SYSTEM_BUS_ADDRESS": NO_SYSTEM_BUS,
                "PATH": f"{work / 'bin'}{os.pathsep}{os.environ['PATH']}",
                "NO_AT_BRIDGE": "0",
                "GTK_A11Y": "atspi",
                "PYTHONPATH": str(cargo_target.ROOT / "src"),  # for the Python reference
            }
            | services
        )
        helpers = prepare(nest) + _a11y(env)
        devices = subprocess.Popen([str(INPUT)], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)  # noqa: S603
        assert devices.stdout is not None
        assert devices.stdout.readline().strip() == "ready", "the test keyboard and pointer did not start"
        window = subprocess.Popen([sys.executable, "-c", TEST_WINDOW], env=env, stdout=subprocess.PIPE, text=True)  # noqa: S603
        with (work / "shell.log").open("w") as shell_log, (work / "bar.log").open("w") as bar_log:
            shell = subprocess.Popen(  # noqa: S603 - the repository's own desktop process, or the reference
                shell_command or [str(SHELL)], env=env, stdout=shell_log, stderr=subprocess.STDOUT, text=True
            )
            bar = subprocess.Popen([str(BAR)], env=env, stdout=bar_log, stderr=subprocess.STDOUT, text=True)  # noqa: S603
        found = Desk(nest, env, work, config, image, shell, bar, devices, [*helpers, window], appearance=appearance)
        try:
            assert wait_for(
                lambda: {"neodesk-wallpaper", "neodesk-bar", "neodesk-dock"} <= set(found.layers()), START_S
            )
            assert window.stdout is not None
            assert window.stdout.readline().strip() == "ready", "the test window did not start"
            found.pointer(SCREEN[0] // 2, SCREEN[1] // 2)
            found.settled()
            found.rest = found.capture("rest")
            yield found
        finally:
            stopping: list[subprocess.Popen[Any]] = [shell, bar, devices, window, *helpers]
            for process in stopping:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=REQUEST_S)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
