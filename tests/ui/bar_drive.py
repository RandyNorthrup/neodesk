# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The bar driven from outside, as a person and its services drive it.

The same scenario runs against the Python bar (``python -m neodesk.cli bar``) and the native bar (``neodesk-bar``).

``running_bar`` starts one implementation in a fresh headless Sway with a fake Hyprland, an accessibility bus and the
buses a test gives (dbusmock services); ``Drive`` moves and clicks a virtual pointer, types keys
(wtype), photographs the output (grim) and reads the bar's accessibility tree (AT-SPI). Nothing reaches into either
implementation's objects.
"""

import contextlib
import datetime as dt
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import gi

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GLib  # noqa: E402

from tests.ui import native_bar, private_system  # noqa: E402
from tests.ui.harness import Session, headless_sway  # noqa: E402

ROOT = Path(__file__).parents[2]
HERE = Path(__file__).parent
IMPLEMENTATIONS = ("native",)
CLOCK_FORMAT = "%a %b %d  %I:%M %p"
POWER_SUPPLY_PATH = Path("/sys/class/power_supply")
TRAY_WATCHER = "org.kde.StatusNotifierWatcher"
TRAY_WATCHER_PATH = "/StatusNotifierWatcher"
TRAY_ITEM = "org.kde.StatusNotifierItem"
TRAY_DEFAULT_ITEM_PATH = "/StatusNotifierItem"


class FakeHyprland:
    """Hyprland's two sockets in a temporary folder: requests answered from a table, events sent on demand."""

    def __init__(self, folder: Path, answers: dict[str, str]) -> None:
        self.folder, self.answers = folder, answers
        self.requests: list[str] = []
        self.requests_server = socket.socket(socket.AF_UNIX)
        self.requests_server.bind(str(folder / ".socket.sock"))
        self.requests_server.listen()
        self.events_server = socket.socket(socket.AF_UNIX)
        self.events_server.bind(str(folder / ".socket2.sock"))
        self.events_server.listen()
        self.listeners: list[socket.socket] = []
        threading.Thread(target=self._serve_requests, daemon=True).start()
        threading.Thread(target=self._accept_listeners, daemon=True).start()

    def _serve_requests(self) -> None:
        while True:
            try:
                conn, _ = self.requests_server.accept()
            except OSError:
                return
            with conn:
                request = conn.recv(4096).decode()
                self.requests.append(request)
                conn.sendall(self.answers.get(request, "ok").encode())

    def _accept_listeners(self) -> None:
        while True:
            try:
                conn, _ = self.events_server.accept()
            except OSError:
                return
            self.listeners.append(conn)

    def send(self, line: str) -> None:
        for conn in self.listeners:
            conn.sendall(f"{line}\n".encode())

    def close(self) -> None:
        for conn in self.listeners:
            conn.close()
        self.requests_server.close()
        self.events_server.close()


def clock_text(now: dt.datetime) -> str:
    """The bar's clock text for ``now``."""
    return now.strftime(CLOCK_FORMAT)


def _sysfs_line(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def _sysfs_int(path: Path) -> int | None:
    raw = _sysfs_line(path)
    try:
        return int(raw)
    except ValueError:
        return None


def write_supply(supply: Path, name: str, values: dict[str, object]) -> None:
    """Write a fake sysfs power_supply device folder."""
    folder = supply / name
    folder.mkdir(parents=True, exist_ok=True)
    for key, value in values.items():
        (folder / key).write_text(f"{value}\n", encoding="utf-8")


def macbook(supply: Path, status: str, current: int, online: int = 0, charge_now: int = 3_000_000) -> None:
    """The owner's MacBook: BAT0 reports charge (µAh), voltage and current; ADP1 says whether it is online."""
    write_supply(supply, "ADP1", {"type": "Mains", "online": online, "uevent": ""})
    write_supply(
        supply,
        "BAT0",
        {
            "type": "Battery",
            "status": status,
            "capacity": 1,
            "charge_now": charge_now,
            "charge_full": 4_381_000,
            "voltage_now": 12_000_000,
            "current_now": current,
            "uevent": "",
        },
    )


def battery_text(supply: Path = POWER_SUPPLY_PATH) -> str:
    """The bar's battery label for ``supply`` ("" when no battery exists)."""
    try:
        folders = sorted(supply.iterdir())
    except OSError:
        return ""
    bats = [f for f in folders if _sysfs_line(f / "type") == "Battery"]
    if not bats:
        return ""
    online = any(
        _sysfs_int(f / "online") == 1
        for f in folders
        if (f / "online").exists() and _sysfs_line(f / "type") != "Battery"
    )
    now_total, full_total = 0, 0
    for bat in bats:
        now_v = _sysfs_int(bat / "charge_now") or _sysfs_int(bat / "energy_now")
        full_v = _sysfs_int(bat / "charge_full") or _sysfs_int(bat / "energy_full")
        if now_v is not None and full_v:
            now_total += now_v
            full_total += full_v
    if full_total > 0:
        capacity = round(100 * now_total / full_total)
    else:
        cap = _sysfs_int(bats[0] / "capacity")
        if cap is None:
            return ""
        capacity = cap
    status = _sysfs_line(bats[0] / "status")
    if status == "Charging":
        return f"Charging {capacity}%"
    if status in {"Full", "Not charging"} or (online and status in {"Discharging", "Unknown", ""}):
        return f"Plugged in {capacity}%"
    return f"On battery {capacity}%"


# The native bar draws Bluetooth, the network, the volume and the battery as icons (docs/native/bar-icons.md), each
# item named for screen readers by its state in words: what the Python bar's (Waybar's) text says, as the native
# bar's name begins. Anything else (the workspaces, the clock, Offline, Wi-Fi <name>) is named alike.
SPOKEN = (
    (re.compile(r"^Vol (\d+)%$"), r"Volume \1 %"),
    (re.compile(r"^Vol\b"), "Volume"),
    (re.compile(r"^Muted$"), "Volume"),
    (re.compile(r"^BT Off$"), "Bluetooth off"),
    (re.compile(r"^BT On$"), "Bluetooth on"),
    (re.compile(r"^BT\b"), "Bluetooth"),
    (re.compile(r"^Plugged in (\d+)%$"), r"Battery \1 %, plugged in"),
    (re.compile(r"^Charging (\d+)%$"), r"Battery \1 %, charging"),
    (re.compile(r"^On battery (\d+)%$"), r"Battery \1 %, on battery"),
    (re.compile(r"^(Plugged|Charging|On)$"), "Battery"),
)


def spoken(implementation: str, text: str) -> str:
    """How ``implementation`` names the item the Python bar labels ``text`` (the start of its name)."""
    if implementation != "native":
        return text
    for pattern, name in SPOKEN:
        if pattern.search(text):
            return pattern.sub(name, text)
    return text


SWAYMSG = "/usr/bin/swaymsg"
GRIM = "/usr/bin/grim"
WTYPE = "/usr/bin/wtype"
BUS_LAUNCHER = "/usr/lib/at-spi-bus-launcher"
REGISTRY = "/usr/lib/at-spi2-registryd"
SIGNATURE = "neodesk-test"
KEYBOARD_HOLD_MS = 3_600_000
NOWHERE = "unix:path=/nonexistent/neodesk-test-bus"  # no such bus: the service is missing
START_S = 20.0
BAR_LEFT_EDGE = (0x8A, 0x9D, 0xB6)  # the bar's gradient starts with #8a9db6 (Slate, default theme)
WIDTH, HEIGHT = 1280, 800
BLACK = (0, 0, 0)

FAKE_SYSTEMD_RUN = """#!/bin/sh
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
printf '%s\\n' "$*" >> {log}
exec "$@"
"""

type Node = dict[str, Any]
type Pixel = tuple[int, int, int]


def workspaces_answers(connector: str, ids: tuple[int, ...], active: int) -> dict[str, str]:
    """Hyprland's answers for numbered workspaces on one monitor (no windows)."""
    listed = [{"id": n, "name": str(n), "monitor": connector} for n in ids]
    monitor = {
        "name": connector,
        "activeWorkspace": {"id": active},
        "width": WIDTH,
        "height": HEIGHT,
        "scale": 1.0,
        "x": 0,
        "y": 0,
    }
    return {
        "j/workspaces": json.dumps(listed),
        "j/monitors": json.dumps([monitor]),
        "j/clients": "[]",
        "j/activeworkspace": json.dumps({"name": str(active)}),
    }


@dataclass
class Shot:
    """A picture of the output (binary PPM, as grim writes it)."""

    width: int
    height: int
    pixels: bytes

    @classmethod
    def of(cls, ppm: bytes) -> Shot:
        fields: list[bytes] = []
        offset = 0
        while len(fields) < 4:
            while ppm[offset : offset + 1].isspace():
                offset += 1
            end = offset
            while not ppm[end : end + 1].isspace():
                end += 1
            fields.append(ppm[offset:end])
            offset = end
        return cls(int(fields[1]), int(fields[2]), ppm[offset + 1 :])

    def pixel(self, x: int, y: int) -> Pixel:
        i = (y * self.width + x) * 3
        r, g, b = self.pixels[i : i + 3]
        return r, g, b

    def lit_box(self, top: int, bottom: int) -> tuple[int, int, int, int] | None:
        """The box of every pixel that is not black between rows ``top`` and ``bottom`` (x, y, width, height)."""
        rows = [y for y in range(top, bottom) if any(self.pixels[(y * self.width) * 3 : (y + 1) * self.width * 3])]
        if not rows:
            return None
        columns = [x for x in range(self.width) if any(self.pixel(x, y) != BLACK for y in rows)]
        return columns[0], rows[0], columns[-1] - columns[0] + 1, rows[-1] - rows[0] + 1


@dataclass
class Drive:
    """A running bar and the hands and eyes to drive it."""

    implementation: str
    session: Session
    home: Path
    process: subprocess.Popen[str]
    hyprland: FakeHyprland
    env: dict[str, str]
    mouse: subprocess.Popen[str]
    helpers: list[subprocess.Popen[bytes]] = field(default_factory=list)
    layout: tuple[int, int] = (WIDTH, HEIGHT)  # the outputs' box the pointer moves in (logical pixels)

    def sway(self, *command: str) -> str:
        socket = next(self.session.runtime_dir.glob("sway-ipc.*.sock"))
        done = subprocess.run(  # noqa: S603 - the test's own Sway
            [SWAYMSG, "-s", str(socket), *command], env=self.env, capture_output=True, text=True, check=True
        )
        return done.stdout

    def _mouse(self, *words: object) -> None:
        assert self.mouse.stdin is not None
        assert self.mouse.stdout is not None
        self.mouse.stdin.write(" ".join(str(w) for w in words) + "\n")
        self.mouse.stdin.flush()
        assert self.mouse.stdout.readline().strip() == "ok"

    def pointer(self, x: float, y: float) -> None:
        """Move the pointer to (x, y) on the outputs."""
        self._mouse("move", round(x), round(y), *self.layout)

    def click(self, x: float, y: float, button: int = 1) -> None:
        """Click at (x, y) with ``button`` (1 left, 2 middle, 3 right)."""
        self.pointer(x, y)
        self._mouse("press", button)
        self._mouse("release", button)

    def press(self, button: int = 1) -> None:
        """Press ``button`` where the pointer is (and hold it)."""
        self._mouse("press", button)

    def release(self, button: int = 1) -> None:
        """Release ``button``."""
        self._mouse("release", button)

    def scroll(self, steps: int) -> None:
        """Turn the wheel (down for positive steps) where the pointer is."""
        self._mouse("scroll", steps)

    def keys(self, *names: str) -> None:
        """Press and release keys by their XKB names (Escape, Down, Return...)."""
        argv = [WTYPE]
        for name in names:
            argv += ["-k", name]
        subprocess.run(argv, env=self.env, check=True, capture_output=True)  # noqa: S603 - wtype in the test's Sway

    def type_text(self, text: str) -> None:
        """Type ``text``."""
        subprocess.run([WTYPE, text], env=self.env, check=True, capture_output=True)  # noqa: S603

    def shot(self) -> Shot:
        """The output as it is now."""
        ppm = subprocess.run([GRIM, "-t", "ppm", "-"], env=self.env, capture_output=True, check=True).stdout  # noqa: S603
        return Shot.of(ppm)

    def tree(self) -> list[Node]:
        """The bar process's accessibility tree, every window's nodes in order."""
        done = subprocess.run(  # noqa: S603 - our interpreter and our own probe
            [sys.executable, str(HERE / "atspi_dump.py"), str(self.process.pid)],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        return [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]

    def find(self, role: str, name: str | None = None, *, showing: bool = True) -> list[Node]:
        """The nodes with ``role`` (and ``name``) that are on screen."""
        return [
            n
            for n in self.tree()
            if n.get("role") == role and (name is None or n["name"] == name) and (n.get("showing") or not showing)
        ]

    def item(self, name: str) -> Node | None:
        """The bar item (a push button on the bar) that says ``name``, or that starts with it."""
        said = spoken(self.implementation, name)
        found = [n for n in self.find("button") if n["window"] == 0 and n["name"].startswith(said)]
        return found[0] if found else None

    def alive(self) -> bool:
        return self.process.poll() is None

    def started(self) -> list[str]:
        """The programs the bar started (through systemd-run), in order."""
        log = self.home.parent / "started"
        return log.read_text(encoding="utf-8").splitlines() if log.exists() else []


def wait(until: Callable[[], object], seconds: float = 10.0) -> bool:
    """Wait for ``until()``; False after ``seconds``."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if until():
            return True
        time.sleep(0.02)
    return False


def pause(seconds: float) -> None:
    """Let ``seconds`` pass."""
    time.sleep(seconds)


@contextlib.contextmanager
def answering() -> Iterator[None]:
    """This process's fake apps answer D-Bus calls at any time, as real apps do.

    They answered only between two looks at the bar before. On a busy machine one look takes longer than the 2 s that
    the bar waits for an app, so the app's menu did not open.
    """
    loop = GLib.MainLoop()
    thread = threading.Thread(target=loop.run, daemon=True)
    thread.start()
    try:
        yield
    finally:
        GLib.idle_add(loop.quit)  # in the loop: `quit` before it runs would be lost
        thread.join()


def bar_command(implementation: str) -> list[str]:
    """How each implementation's bar is started (as neodesk-bar.service starts it)."""
    if implementation == "native":
        return [str(native_bar.program())]
    return [sys.executable, "-m", "neodesk.cli", "bar"]


POWER_SUPPLY = "/sys/class/power_supply"  # the bar shows a battery only where the kernel lists one here


@contextlib.contextmanager
def running_bar(  # noqa: PLR0913 - the session's parts, each optional but the bar's
    implementation: str,
    tmp_path: Path,
    *,
    config: str = "",
    pinned_tray: tuple[str, ...] = (),
    answers: dict[str, str] | None = None,
    env: dict[str, str] | None = None,
    before: Callable[[Session], subprocess.Popen[bytes] | None] | None = None,
    fakes: tuple[str, ...] = (),
    power_supply: Path | None = None,
) -> Iterator[Drive]:
    """The bar of ``implementation`` on a fresh headless Sway, with ``[bar]`` ``config`` and Hyprland's ``answers``.

    ``env`` gives the buses (system and session, from dbusmock); without them the services are missing. ``before``
    prepares the session before the bar starts (a private PipeWire in its runtime folder) and returns the process to end
    with it, if any. ``fakes`` are programs found on PATH that do nothing (what the bar starts is recorded either way).
    ``power_supply`` is the folder the bar sees as the kernel's power supplies (``private_system``): a scenario with
    a battery brings its own, rather than depend on the machine having one (a CI runner has none) or on its state.
    """
    home = tmp_path / "home"
    (home / ".config" / "neodesk").mkdir(parents=True)
    tools = tmp_path / "bin"
    tools.mkdir()
    started = tmp_path / "started"
    # The test's own systemd-run: it records the program the bar starts and runs it (no user manager here).
    (tools / "systemd-run").write_text(FAKE_SYSTEMD_RUN.format(log=started), encoding="utf-8")
    (tools / "systemd-run").chmod(0o755)
    for fake in fakes:
        (tools / fake).write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        (tools / fake).chmod(0o755)
    (home / ".config" / "neodesk" / "config.toml").write_text(f"[bar]\nenabled = true\n{config}", encoding="utf-8")
    if pinned_tray:
        pins = ", ".join(json.dumps(item) for item in pinned_tray)
        (home / ".config" / "neodesk" / "tray-visibility.toml").write_text(f"pinned = [{pins}]\n", encoding="utf-8")
    with headless_sway(tmp_path) as session, answering():
        folder = session.runtime_dir / "hypr" / SIGNATURE
        folder.mkdir(parents=True)
        hyprland = FakeHyprland(folder, answers or workspaces_answers("HEADLESS-1", (1, 2), 2))
        full = (
            session.env
            | {
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home / ".config"),
                "XDG_STATE_HOME": str(home / ".local" / "state"),
                "HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE,
                "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}",
                "DBUS_SYSTEM_BUS_ADDRESS": NOWHERE,
                "NO_AT_BRIDGE": "0",  # its own accessibility bus (below): the session turns it off
                "GTK_A11Y": "atspi",
                "PATH": f"{tools}:{os.environ.get('PATH', '/usr/bin')}",
            }
            | (env or {})
        )
        helpers = [subprocess.Popen([BUS_LAUNCHER, "--launch-immediately"], env=full)]  # noqa: S603
        pause(0.5)
        helpers.append(subprocess.Popen([REGISTRY], env=full))  # noqa: S603
        pause(0.5)
        prepared = before(session) if before is not None else None
        if prepared is not None:
            helpers.append(prepared)
        mouse = subprocess.Popen(  # noqa: S603 - the virtual pointer built from this repository
            [str(native_bar.build() / "examples" / "pointer")],
            env=full,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        assert mouse.stdout is not None
        assert mouse.stdout.readline().strip() == "ready", "the virtual pointer did not start"
        # A keyboard for the whole session, as a person has one: each wtype adds and removes a virtual keyboard, and
        # without one left the seat would lose its keyboard, and the window its focus, after every key.
        helpers.append(subprocess.Popen([WTYPE, "-s", str(KEYBOARD_HOLD_MS)], env=full))  # noqa: S603
        command = bar_command(implementation)
        if power_supply is not None:
            command = private_system.seeing({POWER_SUPPLY: power_supply}, command)
        process = subprocess.Popen(command, env=full, text=True)  # noqa: S603
        drive = Drive(implementation, session, home, process, hyprland, full, mouse, helpers)
        try:
            assert wait(lambda: drive.shot().pixel(1, 1) == BAR_LEFT_EDGE, START_S), "the bar did not show"
            yield drive
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            if mouse.stdin is not None:
                mouse.stdin.close()
            mouse.wait(timeout=10)
            for helper in helpers:
                helper.terminate()
                helper.wait(timeout=10)
            hyprland.close()


def say(results: list[str], label: str, ok: object) -> None:
    """Record one check as the Python scenarios printed it."""
    results.append(f"{label}: {bool(ok)}")


def environment() -> dict[str, str]:
    """This process's environment (for children that need the test's buses)."""
    return dict(os.environ)
