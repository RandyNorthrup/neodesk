# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Drive the native desktop process (neodesk-shell) from outside, as a user and the desktop do.

The same driver runs the Python warm host (the reference) where a scenario compares the two.

A scenario starts the binary in the headless compositor with a private home, session bus and accessibility bus, then
uses only what is outside the process: its socket's requests, simulated pointer and keys (Sway's seat commands and
wtype), its accessibility tree (tests/ui/atspi_cli.py), the screen (grim) and the files it reads and writes.
"""

import contextlib
import json
import os
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

from tests import cargo_target
from tests.neodesk import ipc
from tests.ui.harness import SWAY_CONFIG, Session, headless_sway

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).parent
APPS = HERE.parent / "fixtures" / "applications"
BINARY = Path(os.environ.get("NEODESK_SHELL", cargo_target.debug() / "neodesk-shell"))
NO_SYSTEM_BUS = "unix:path=/nonexistent/neodesk-test-system-bus"
BUS_LAUNCHER = "/usr/lib/at-spi-bus-launcher"
REGISTRY = "/usr/lib/at-spi2-registryd"
GRIM, SWAYMSG, HYPRCTL = "/usr/bin/grim", "/usr/bin/swaymsg", "/usr/bin/hyprctl"
INPUT = BINARY.parent / "examples" / "test_input"  # one virtual keyboard and pointer for the whole session
DRAG_STEP_S = 0.03  # between the moves of a drag: GTK sees each as motion
READY_TIMEOUT_S = 15.0
REQUEST_TIMEOUT_S = 10.0
POLL_S = 0.05
WAIT_S = 30.0  # a ceiling against a hang, not a measurement: a busy machine may take this long for one step
SCREEN = (1280, 800)
FAKE_SYSTEMD_RUN = '#!/bin/sh\nprintf "%s\\0" "$@" >> {record}\nprintf "\\n" >> {record}\n'
FAKE_RUN_AND_EXEC = (
    '#!/bin/sh\nprintf "%s\\0" "$@" >> {record}\nprintf "\\n" >> {record}\n'
    'while [ "$1" != "--" ]; do shift; done; shift\nexec "$@"\n'
)


@dataclass
class Screen:
    """A screenshot: width, height and RGB bytes, row by row."""

    width: int
    height: int
    pixels: bytes

    def at(self, x: int, y: int) -> tuple[int, int, int]:
        """The colour at (x, y)."""
        start = (y * self.width + x) * 3
        r, g, b = self.pixels[start : start + 3]
        return r, g, b

    def brightness(self, box: tuple[int, int, int, int]) -> float:
        """Mean of all channels over the box (x, y, width, height)."""
        x0, y0, w, h = box
        total = sum(sum(self.at(x, y)) for y in range(y0, y0 + h) for x in range(x0, x0 + w))
        return total / (3 * w * h)


PPM_FIELDS = 4  # magic, width, height, maximum value


def decode_ppm(data: bytes) -> Screen:
    """A binary PPM (P6, 8 bits) as grim writes it: four header fields, one white space, then the pixels."""
    fields: list[bytes] = []
    at = 0
    while len(fields) < PPM_FIELDS:
        while data[at : at + 1].isspace():
            at += 1
        end = at
        while not data[end : end + 1].isspace():
            end += 1
        fields.append(data[at:end])
        at = end
    width, height = int(fields[1]), int(fields[2])
    start = at + 1  # exactly one white space byte ends the header; the pixels may begin with "white space" bytes
    return Screen(width, height, data[start : start + width * height * 3])


@dataclass
class Shell:
    """A running native desktop process and everything outside it a scenario uses."""

    session: Session
    home: Path
    data: Path
    env: dict[str, str]
    process: subprocess.Popen[str]
    log: Path
    launched: Path
    input: subprocess.Popen[str]
    helpers: list[subprocess.Popen[bytes]] = field(default_factory=list)
    started: float = 0.0  # when the process was started (time.monotonic)

    @property
    def socket(self) -> Path:
        """The warm socket."""
        return self.session.runtime_dir / "neodesk-warm.sock"

    @property
    def config_file(self) -> Path:
        """NeoDesk's config file."""
        return self.home / ".config" / "neodesk" / "config.toml"

    def request(self, cmd: str, **args: ipc.JsonValue) -> ipc.JsonValue:
        """Send a request to the warm socket; returns its result."""
        return ipc.call(self.socket, ipc.Request(cmd, args), timeout=REQUEST_TIMEOUT_S)

    def answers(self) -> bool:
        """Whether the process has started: its socket answers.

        The socket is bound before the surfaces are made and served once they are: a test that changed the outputs
        as soon as the socket appeared raced the start-up.
        """
        try:
            return self.request("ping") is not None
        except OSError:
            return False

    def output(self) -> str:
        """What the process has printed so far."""
        return self.log.read_text(encoding="utf-8", errors="replace")

    def tell(self, line: str) -> None:
        """Write ``line`` to the process's input."""
        assert self.process.stdin is not None
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()

    def neodesk(self, *words: str) -> subprocess.CompletedProcess[str]:
        """Run the native ``neodesk`` command (a key press)."""
        command = BINARY.with_name("neodesk")
        return subprocess.run(  # noqa: S603 - the repository's own binary
            [str(command), *words], env=self.env, capture_output=True, text=True, timeout=REQUEST_TIMEOUT_S, check=False
        )

    def _plain(self) -> dict[str, str]:
        return {k: v for k, v in self.env.items() if k != "LD_PRELOAD"}

    def tree(self) -> list[dict[str, object]]:
        """The process's accessibility tree, one node per entry."""
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "atspi_cli.py"), str(self.process.pid), "dump"],
            env=self._plain(),
            capture_output=True,
            text=True,
            timeout=REQUEST_TIMEOUT_S * 3,
            check=False,
        )
        return [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]

    def showing(self, name: str, role: str | None = None) -> list[dict[str, object]]:
        """The showing nodes called ``name`` (of ``role``)."""
        return [n for n in self.tree() if n["name"] == name and n["showing"] and (role is None or n["role"] == role)]

    def act(self, name: str, role: str | None = None) -> bool:
        """Activate the showing node called ``name`` (a click, through its accessible action)."""
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "atspi_cli.py"), str(self.process.pid), "act", name, *([role] if role else [])],
            env=self._plain(),
            capture_output=True,
            text=True,
            timeout=REQUEST_TIMEOUT_S * 3,
            check=False,
        )
        return proc.returncode == 0

    def _atspi(self, *words: str) -> bool:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "atspi_cli.py"), str(self.process.pid), *words],
            env=self._plain(),
            capture_output=True,
            text=True,
            timeout=REQUEST_TIMEOUT_S * 3,
            check=False,
        )
        return proc.returncode == 0

    def act_after(self, anchor: str, name: str) -> bool:
        """Activate the first showing node called ``name`` after the one called ``anchor`` (a row's button)."""
        return self._atspi("act-after", anchor, name)

    def focus(self, name: str, role: str | None = None) -> bool:
        """Give the showing node called ``name`` (of ``role``) the keyboard focus."""
        return self._atspi("focus", name, *([role] if role else []))

    def sway(self, *command: str) -> str:
        """Send ``command`` to the test compositor: its answer."""
        sock = next(self.session.runtime_dir.glob("sway-ipc.*.sock"))
        argv = [SWAYMSG, "-s", str(sock), *command]
        return subprocess.run(argv, env=self._plain(), check=True, capture_output=True, text=True).stdout  # noqa: S603

    def close_window(self) -> None:
        """Close the focused window, as its close button or Alt+F4 asks the compositor to."""
        self.sway("kill")

    def resize_screen(self, width: int, height: int) -> None:
        """Give the test compositor's screen another size (a tiled window follows it).

        The test pointer's positions are fractions of its extent (``test_input``'s ``extent``): it is the screen's new
        size too, or a click after the change lands where the old size's fraction is.
        """
        self.sway("output", "HEADLESS-1", "resolution", f"{width}x{height}")
        self._input(f"extent {width} {height}")

    def hyprctl(self, *words: str) -> str:
        """``hyprctl`` against the session's Hyprland (``running(hyprland=…)``): its answer."""
        done = subprocess.run(  # noqa: S603 - the system's hyprctl, on the test's own Hyprland
            [HYPRCTL, *words], env=self._plain(), capture_output=True, text=True, check=True, timeout=REQUEST_TIMEOUT_S
        )
        return done.stdout

    def pointer(self, x: float, y: float) -> None:
        """Move the pointer to (x, y) on the screen."""
        self._input(f"move {round(x)} {round(y)}")

    def click(self, x: float, y: float, button: str = "left") -> None:
        """Click at (x, y) on the screen (``button``: left or right)."""
        self.pointer(x, y)
        self._input(f"press {button}")
        self._input(f"release {button}")

    def double_click(self, x: float, y: float) -> None:
        """Click twice at (x, y), as fast as a double click."""
        self.pointer(x, y)
        for _ in range(2):
            self._input("press left")
            self._input("release left")

    def drag(
        self,
        start: tuple[float, float],
        end: tuple[float, float],
        steps: int = 8,
        held: str = "",
        *,
        before_release: Callable[[], object] | None = None,
    ) -> None:
        """Press the left button at ``start``, move to ``end`` in ``steps`` and let go.

        ``held`` (ctrl, shift, alt…) is held all along; ``before_release`` runs at ``end``, the button still down
        (to look at the screen, or to wait there).
        """
        self.pointer(*start)
        if held:
            self._input(f"hold {held}")
        self._input("press left")
        for step in range(1, steps + 1):
            self.pointer(start[0] + (end[0] - start[0]) * step / steps, start[1] + (end[1] - start[1]) * step / steps)
            time.sleep(DRAG_STEP_S)
        if before_release is not None:
            before_release()
        self._input("release left")
        if held:
            self._input("hold none")

    def _input(self, line: str) -> None:
        assert self.input.stdin is not None
        assert self.input.stdout is not None
        self.input.stdin.write(line + "\n")
        self.input.stdin.flush()
        answer = self.input.stdout.readline().strip()
        if answer != "ok":
            msg = f"the test input could not do {line!r}: {answer!r}"
            raise RuntimeError(msg)

    def scroll(self, steps: int, held: str = "") -> None:
        """Turn the wheel ``steps`` notches (down when positive) where the pointer is, ``held`` (ctrl…) held."""
        if held:
            self._input(f"hold {held}")
        self._input(f"scroll {steps}")
        if held:
            self._input("hold none")

    def key(self, *names: str, modifier: str = "") -> None:
        """Press keys by name (Escape, Return, Down…), with Ctrl or Shift when ``modifier`` says so."""
        for name in names:
            self._input(f"{modifier or 'key'} {name}")

    def key_down(self, name: str) -> None:
        """Hold a key down without releasing it (triggers Wayland key repeat until ``key_up``)."""
        self._input(f"key-down {name}")

    def key_up(self, name: str) -> None:
        """Release a key previously pressed with ``key_down``."""
        self._input(f"key-up {name}")

    def type(self, text: str) -> None:
        """Type ``text`` on the keyboard."""
        self._input(f"type {text}")

    def screen(self, output: str | None = None) -> Screen:
        """A screenshot (of ``output``, or the first)."""
        argv = [GRIM, "-t", "ppm", *(["-o", output] if output else []), "-"]
        shot = subprocess.run(argv, env=self._plain(), check=True, capture_output=True)  # noqa: S603
        return decode_ppm(shot.stdout)

    def save_screen(self, path: Path) -> None:
        """Keep a screenshot as a PNG at ``path`` (to look at what a test saw)."""
        path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run([GRIM, "-t", "png", str(path)], env=self._plain(), check=True, capture_output=True)  # noqa: S603

    def configure(self, text: str) -> None:
        """Replace the config file (the process follows it)."""
        self.config_file.parent.mkdir(parents=True, exist_ok=True)
        temporary = self.config_file.with_suffix(".tmp")
        temporary.write_text(text, encoding="utf-8")
        temporary.replace(self.config_file)  # as NeoDesk saves it: a finished copy renamed over the file

    def launches(self) -> list[list[str]]:
        """Every command started in a systemd scope so far (the test's systemd-run records them)."""
        if not self.launched.exists():
            return []
        return [line.split("\0")[:-1] for line in self.launched.read_text(encoding="utf-8").splitlines() if line]


def extents(node: dict[str, object]) -> tuple[int, int, int, int]:
    """A node's extents: x, y, width, height in its window."""
    box = node.get("extents")
    if not isinstance(box, list) or len(box) != 4:
        msg = f"no extents: {node}"
        raise TypeError(msg)
    x, y, w, h = (int(v) for v in box)
    return x, y, w, h


def name_of(node: dict[str, object]) -> str:
    """A node's accessible name."""
    return str(node.get("name", ""))


def wait_for(ready: Callable[[], object], timeout: float = WAIT_S) -> bool:
    """Whether ``ready()`` became true within ``timeout`` seconds (it is asked until it is)."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if ready():
            return True
        time.sleep(POLL_S)
    return bool(ready())


def _gdbus(env: dict[str, str], *args: str) -> str:
    proc = subprocess.run(["gdbus", "call", *args], env=env, capture_output=True, text=True, check=False)  # noqa: S603, S607
    return proc.stdout.strip() if proc.returncode == 0 else ""


def _owned(env: dict[str, str], bus: list[str], name: str) -> bool:
    answer = _gdbus(
        env, *bus, "--dest", "org.freedesktop.DBus", "--object-path", "/org/freedesktop/DBus",
        "--method", "org.freedesktop.DBus.NameHasOwner", name,
    )  # fmt: skip
    return answer == "(true,)"


def _start_a11y(env: dict[str, str]) -> list[subprocess.Popen[bytes]]:
    """The accessibility bus and its registry, on the session's private bus (no systemd activation there).

    Each is waited for by its bus name, so the process starts with both there and registers at once.
    """
    bus = subprocess.Popen([BUS_LAUNCHER, "--launch-immediately"], env=env)  # noqa: S603
    if not wait_for(lambda: _owned(env, ["--session"], "org.a11y.Bus"), READY_TIMEOUT_S):
        msg = "the accessibility bus did not start"
        raise RuntimeError(msg)
    registry = subprocess.Popen([REGISTRY], env=env)  # noqa: S603
    address = _gdbus(env, "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus",
                     "--method", "org.a11y.Bus.GetAddress")  # fmt: skip
    a11y_bus = ["--address", address.removeprefix("('").removesuffix("',)")]
    if not wait_for(lambda: _owned(env, a11y_bus, "org.a11y.atspi.Registry"), READY_TIMEOUT_S):
        msg = "the accessibility registry did not start"
        raise RuntimeError(msg)
    return [bus, registry]


def _lay_out(  # noqa: PLR0913 - the parts of one scenario's folders, by keyword
    home: Path,
    data: Path,
    tools: Path,
    launched: Path,
    *,
    apps: dict[str, str] | None,
    programs: dict[str, str] | None,
    run_launched: bool,
) -> None:
    """The scenario's folders: the fixture apps (plus ``apps``), a recording systemd-run and ``programs`` on PATH."""
    (data / "applications").mkdir(parents=True)
    for desktop in APPS.iterdir():
        (data / "applications" / desktop.name).write_bytes(desktop.read_bytes())
    for name, entry in (apps or {}).items():
        (data / "applications" / name).write_text(entry, encoding="utf-8")
    tools.mkdir()
    script = FAKE_RUN_AND_EXEC if run_launched else FAKE_SYSTEMD_RUN
    (tools / "systemd-run").write_text(script.format(record=launched), encoding="utf-8")
    (tools / "systemd-run").chmod(0o755)
    for name, text in (programs or {}).items():
        (tools / name).write_text(text, encoding="utf-8")
        (tools / name).chmod(0o755)
    home.mkdir(exist_ok=True)  # a test may have written into it first


@contextlib.contextmanager
def running(  # noqa: PLR0913 - the options of a scenario, by keyword
    tmp_path: Path,
    config: str = "",
    *,
    gpu: bool = False,
    extra_env: dict[str, str] | None = None,
    run_launched: bool = False,
    a11y: bool = True,
    command: list[str] | None = None,
    apps: dict[str, str] | None = None,
    ready_line: str | None = None,
    programs: dict[str, str] | None = None,
    wait: bool = True,
    prepare: Callable[[Session], None] | None = None,
    hyprland: str | None = None,
    sway_config: str = SWAY_CONFIG,
) -> Iterator[Shell]:
    """Start the native desktop process (or ``command``, the reference) in a headless Sway; stop it all on exit.

    ``config`` is the config file's text. The fixture apps are the only installed apps. Commands the process starts
    in a systemd scope are recorded (``Shell.launches``) and, with ``run_launched``, also run. ``apps`` adds desktop
    entries (file name: text) to the fixture apps. A ``command`` that serves no socket (a test program) is ready once
    it prints ``ready_line``; ``Shell.tell`` writes a line to its input. ``programs`` puts scripts (name: text) first
    on the process's PATH, in place of the system's programs of those names (a fake grim). Without ``wait`` it is
    yielded as soon as it is started, not once it answers. ``prepare`` sets up what
    must be in the session before the process starts (a stand-in Hyprland socket in its runtime folder).
    ``sway_config`` is the test compositor's configuration (its output's size and scale). With ``hyprland`` (more of
    its configuration, or ""), the process runs on the real Hyprland nested in the headless Sway
    (``tests/ui/hyprland_nest.py``: 1280 x 800 at scale 2, on the GPU) for what only Hyprland has; ``Shell.hyprctl``
    asks it.
    """
    compositor = headless_sway(tmp_path, gpu=gpu, config=sway_config) if hyprland is None else _nest(tmp_path, hyprland)
    with compositor as session:
        home, data, tools = tmp_path / "home", tmp_path / "data", tmp_path / "bin"
        launched = tmp_path / "systemd-run.record"
        _lay_out(home, data, tools, launched, apps=apps, programs=programs, run_launched=run_launched)
        env = (
            session.env
            | {
                "HOME": str(home),
                "XDG_DATA_DIRS": str(data),
                "XDG_DATA_HOME": str(data),
                "GSETTINGS_SCHEMA_DIR": "/usr/share/glib-2.0/schemas",
                "DBUS_SYSTEM_BUS_ADDRESS": NO_SYSTEM_BUS,
                "PYTHONPATH": str(ROOT / "src"),
                "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
                "NO_AT_BRIDGE": "0",
                "GTK_A11Y": "atspi" if a11y else "none",
            }
            | (extra_env or {})
        )
        if config:
            (home / ".config" / "neodesk").mkdir(parents=True)
            (home / ".config" / "neodesk" / "config.toml").write_text(config, encoding="utf-8")
        if prepare is not None:
            prepare(session)
        helpers = _start_a11y(env) if a11y else []
        devices = subprocess.Popen(  # noqa: S603 - the repository's own test tool
            [str(INPUT)], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        assert devices.stdout is not None
        if devices.stdout.readline().strip() != "ready":
            msg = "the test keyboard and pointer did not start"
            raise RuntimeError(msg)
        log = tmp_path / "shell.log"
        began = time.monotonic()
        with log.open("w") as out:
            process = subprocess.Popen(  # noqa: S603 - the repository's own binary, or the reference
                command or [str(BINARY)],
                env=env,
                stdin=subprocess.PIPE,
                stdout=out,
                stderr=subprocess.STDOUT,
                text=True,
            )
        shell = Shell(session, home, data, env, process, log, launched, devices, helpers, began)
        try:
            started = (lambda: ready_line in shell.output()) if ready_line else shell.answers
            if not wait:  # the caller times its own requests from the start (Shell.started)
                started = lambda: True  # noqa: E731 - one more readiness test, as the two above
            if not wait_for(started, READY_TIMEOUT_S) or process.poll() is not None:
                msg = f"neodesk-shell did not start: {log.read_text(encoding='utf-8')[-3000:]}"
                raise RuntimeError(msg)
            yield shell
        finally:
            process.terminate()
            try:
                process.wait(timeout=READY_TIMEOUT_S)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            devices.terminate()
            devices.wait(timeout=READY_TIMEOUT_S)
            for helper in helpers:
                helper.terminate()
                helper.wait(timeout=READY_TIMEOUT_S)


@contextlib.contextmanager
def _nest(tmp_path: Path, extra: str) -> Iterator[Session]:
    """A nested Hyprland, as the session the process runs in."""
    from tests.ui.hyprland_nest import nested_hyprland  # noqa: PLC0415 - only the Hyprland scenarios need it

    with nested_hyprland(tmp_path, extra) as nest:
        yield Session(nest.env, nest.runtime_dir)


def binary_built() -> bool:
    """Whether the native binaries are there to test (``cargo build`` makes them)."""
    return all(path.exists() for path in (BINARY, BINARY.with_name("neodesk"), INPUT)) and bool(shutil.which(GRIM))
