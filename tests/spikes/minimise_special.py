# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Spike (File Explorer, Phase 0): minimise a window to a hidden special workspace and restore it, on Hyprland.

Hyprland has no minimised state; File Explorer emulates Windows' minimise button by moving its window to a special
workspace that is never shown (docs/native/files-port.md, WIN-02, Q17). This runs only on the nested Hyprland of the
glass audit (``tests/ui/hyprland_nest.py``), never on the owner's: a GTK 4 window (two of them, so focus has
somewhere to go) is minimised and restored, and the compositor's answers, the screen, the window's own frame clock
and the timings are recorded.

Run: ``packaging/test-scope.sh .venv/bin/python -m tests.spikes.minimise_special [report.json]``
"""

import json
import os
import select
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

import cairo

from tests import idle
from tests.ui.hyprland_nest import SCALE, Nest, nested_hyprland
from tests.ui.shell_driver import decode_ppm

SPECIAL = "special:minimized"
START_S = 30.0
POLL_S = 0.01
SETTLE_S = 1.0
ROUNDS = 20
ANSWER_S = 10.0  # the test window answers a request at once; a ceiling against a hang
READ_BYTES = 4096
WINDOW_X, WINDOW_Y, WINDOW_W, WINDOW_H = 200, 150, 700, 450  # the floating window under test, logical pixels
BORDER_REACH = 3  # Hyprland draws the border just outside the window
DARK = 100  # the border's channels are below this; the light window behind is far above it
_pending: dict[int, bytes] = {}  # what each test window wrote after its last whole line
SHOTS = Path(tempfile.gettempdir()) / "neodesk-spikes"  # screenshots to look at; staged content only
# The window under test counts its frames (GTK's frame clock ticks only while the compositor asks for frames) and
# prints the count when asked on stdin, so a minimised window's drawing can be seen to stop or go on.
WINDOW = """
import os
import sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk
ticks = [0]
app = Gtk.Application(application_id=sys.argv[1])
def show(app):
    window = Gtk.ApplicationWindow(application=app, title=sys.argv[1])
    window.set_default_size(640, 400)
    entry = Gtk.Entry(text="typed before minimising")
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    box.append(entry)
    area = Gtk.DrawingArea(hexpand=True, vexpand=True)
    def tick(widget, clock):
        ticks[0] += 1
        widget.queue_draw()
        return True
    area.add_tick_callback(tick)
    box.append(area)
    window.set_child(box)
    window.present()
    pending = [b""]
    def ask(channel, condition):
        # The file descriptor itself, unbuffered: a buffered reader could keep a request the watch then never sees.
        data = os.read(0, 4096)
        if not data:
            app.quit()
            return False
        pending[0] += data
        while b"\\n" in pending[0]:
            line, pending[0] = pending[0].split(b"\\n", 1)
            extra = ""
            if line.strip() == b"minimize":
                # What a minimise button does: GdkToplevel.minimize sends xdg_toplevel.set_minimized, and says
                # False when the compositor does not offer minimising (xdg_toplevel's wm_capabilities).
                extra = f" sent {window.get_surface().minimize()}"
            print(f"ticks {ticks[0]} entry {entry.get_text()!r}{extra}", flush=True)
        return True
    GLib.io_add_watch(GLib.IOChannel.unix_new(0), GLib.PRIORITY_DEFAULT, GLib.IOCondition.IN, ask)
    print("ready", flush=True)
app.connect("activate", show)
app.run([])
"""
# The compositor's side of a minimise button: Hyprland has no minimised state, but it reports a window's request
# to be minimised (xdg_toplevel.set_minimized) as the Lua event "window.minimize". This hook, which NeoDesk would add
# to its Hyprland configuration, moves the window to the hidden workspace and remembers where it was;
# neodesk_restore puts it back and focuses it (for the dock and the switcher).
HOOK = """
neodesk_minimised = {}
neodesk_minimise_events = 0
hl.on("window.minimize", function(window, ...)
    neodesk_minimise_events = neodesk_minimise_events + 1
    if window == nil or window.workspace == nil or window.workspace.special then return end
    neodesk_minimised[window.address] = window.workspace.id
    hl.dispatch(hl.dsp.window.move({ workspace = "special:minimized", follow = false,
        window = "address:" .. window.address }))
end)
function neodesk_restore(address)
    local workspace = neodesk_minimised[address] or hl.get_active_workspace().id
    neodesk_minimised[address] = nil
    hl.dispatch(hl.dsp.window.move({ workspace = workspace, follow = false, window = "address:" .. address }))
    hl.dispatch(hl.dsp.focus({ window = "address:" .. address }))
end
"""


def clients(nest: Nest) -> list[dict[str, Any]]:
    """Hyprland's clients."""
    found: list[dict[str, Any]] = json.loads(nest.hyprctl("clients", "-j"))
    return found


def client(nest: Nest, klass: str) -> dict[str, Any]:
    """The client of class ``klass``."""
    return next(c for c in clients(nest) if c["class"] == klass)


def active(nest: Nest) -> str:
    """The class of the focused window (empty when none is)."""
    found: dict[str, Any] = json.loads(nest.hyprctl("activewindow", "-j"))
    return str(found.get("class", ""))


def dispatch(nest: Nest, code: str) -> str:
    """A dispatcher's answer ("ok" when it was done); Hyprland 0.57 takes dispatchers as Lua."""
    return nest.hyprctl("dispatch", code).strip()


def minimise(address: str) -> str:
    """The dispatcher moving a window to the hidden workspace without following it."""
    return f'hl.dsp.window.move({{ workspace = "{SPECIAL}", follow = false, window = "address:{address}" }})'


def restore(address: str, workspace: int) -> str:
    """The dispatcher moving a window back to ``workspace`` without following it."""
    return f'hl.dsp.window.move({{ workspace = {workspace}, follow = false, window = "address:{address}" }})'


def save_png(ppm: Path, png: Path) -> None:
    """A screenshot (binary PPM) as a half-size PNG, to look at."""
    screen = decode_ppm(ppm.read_bytes())
    width, height, pixels = screen.width, screen.height, screen.pixels
    half_w, half_h = width // 2, height // 2
    surface = cairo.ImageSurface(cairo.FORMAT_RGB24, half_w, half_h)
    stride = surface.get_stride()
    data = surface.get_data()
    for y in range(half_h):
        row = (2 * y) * width * 3
        for x in range(half_w):
            at = row + 2 * x * 3
            out = y * stride + x * 4
            data[out : out + 4] = bytes((pixels[at + 2], pixels[at + 1], pixels[at], 255))
    surface.mark_dirty()
    png.parent.mkdir(parents=True, exist_ok=True)
    surface.write_to_png(str(png))


def wait(condition: Any, what: str) -> float:  # noqa: ANN401 - any predicate
    """Seconds until ``condition()`` holds (a ceiling against a hang)."""
    start = time.monotonic()
    while not condition():
        if time.monotonic() - start > START_S:
            msg = f"timed out waiting for {what}"
            raise TimeoutError(msg)
        time.sleep(POLL_S)
    return time.monotonic() - start


def read_line(window: subprocess.Popen[bytes], what: str) -> str:
    """The test window's next line, within ANSWER_S; a clear failure (never a hang) otherwise."""
    assert window.stdout is not None
    fd = window.stdout.fileno()
    pending = _pending.get(window.pid, b"")
    deadline = time.monotonic() + ANSWER_S
    while b"\n" not in pending:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or window.poll() is not None:
            msg = f"the test window gave no {what} within {ANSWER_S} s (its exit status: {window.poll()})"
            raise TimeoutError(msg)
        ready, _, _ = select.select([fd], [], [], remaining)
        if ready:
            chunk = os.read(fd, READ_BYTES)
            if not chunk:
                msg = f"the test window closed its output before {what}"
                raise RuntimeError(msg)
            pending += chunk
    line, _pending[window.pid] = pending.split(b"\n", 1)
    return line.decode().strip()


def request(window: subprocess.Popen[bytes], line: str) -> str:
    """Send the test window one request line; its answer (bounded by ANSWER_S)."""
    assert window.stdin is not None
    window.stdin.write(line.encode() + b"\n")
    window.stdin.flush()
    return read_line(window, f"answer to {line!r}")


def ask(window: subprocess.Popen[bytes]) -> str:
    """The window's frame count and entry text."""
    return request(window, "?")


def ticks(window: subprocess.Popen[bytes]) -> int:
    """How many frames the window has drawn."""
    return int(ask(window).split()[1])


def frame_shown(nest: Nest) -> float:
    """The share of the floating window's left border (logical x 200, y 160-590) drawn dark on screen.

    About 1 while the window is shown there; about 0 when the window behind (light grey) shows instead.
    """
    screen = decode_ppm(nest.screenshot())
    rows = range((WINDOW_Y + 10) * SCALE, (WINDOW_Y + WINDOW_H - 10) * SCALE)
    columns = range((WINDOW_X - BORDER_REACH) * SCALE, (WINDOW_X + 1) * SCALE)
    dark = [any(max(screen.at(x, y)) < DARK for x in columns) for y in rows]
    return sum(dark) / len(dark)


def start_window(nest: Nest, klass: str) -> subprocess.Popen[bytes]:
    """A test window of class ``klass``, mapped."""
    window = subprocess.Popen(  # noqa: S603 - this interpreter with the script above
        [sys.executable, "-c", WINDOW, klass],
        env=nest.env | {"GDK_BACKEND": "wayland"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    )
    if read_line(window, f"'ready' from {klass}") != "ready":
        msg = f"{klass} did not start"
        raise RuntimeError(msg)
    wait(lambda: any(c["class"] == klass for c in clients(nest)), f"{klass} mapped")
    return window


def client_request(nest: Nest, window: subprocess.Popen[bytes], address: str, before: dict[str, Any]) -> dict[str, Any]:
    """The window asks to be minimised itself (GTK's gtk_window_minimize); the hook does the rest."""
    found: dict[str, Any] = {}
    requests_ms, restores_ms = [], []
    for _ in range(ROUNDS):
        started = time.monotonic()
        found["window_said"] = request(window, "minimize")
        try:
            wait(lambda: client(nest, "org.neodesk.SpikeMinimise")["workspace"]["name"] == SPECIAL, "hook")
        except TimeoutError:
            found["hook_moved_window"] = False
            found["hook_events"] = nest.hyprctl("repl", "return neodesk_minimise_events").strip()
            return found
        requests_ms.append(round((time.monotonic() - started) * 1000, 2))
        started = time.monotonic()
        nest.hyprctl("eval", f'neodesk_restore("{address}")')
        restores_ms.append(round((time.monotonic() - started) * 1000, 2))
    after = client(nest, "org.neodesk.SpikeMinimise")
    found["hook_moved_window"] = True
    found["request_to_hidden_ms"] = sorted(requests_ms)
    found["hook_restore_ms"] = sorted(restores_ms)
    found["hook_restored_exactly"] = all(after[k] == before[k] for k in ("workspace", "at", "size", "floating"))
    found["hook_focus_after"] = active(nest)
    return found


def run(work: Path) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario
    """Minimise and restore a window on a nested Hyprland; what was seen."""
    result: dict[str, Any] = {"load_before": idle.load()}
    with nested_hyprland(work, HOOK) as nest:
        other = start_window(nest, "org.neodesk.SpikeOther")
        window = start_window(nest, "org.neodesk.SpikeMinimise")
        try:
            address = client(nest, "org.neodesk.SpikeMinimise")["address"]
            target = f'window = "address:{address}"'
            dispatch(nest, f'hl.dsp.window.float({{ action = "enable", {target} }})')
            dispatch(nest, f"hl.dsp.window.resize({{ x = {WINDOW_W}, y = {WINDOW_H}, {target} }})")
            dispatch(nest, f"hl.dsp.window.move({{ x = {WINDOW_X}, y = {WINDOW_Y}, {target} }})")
            dispatch(nest, f"hl.dsp.focus({{ {target} }})")
            time.sleep(SETTLE_S)
            before = client(nest, "org.neodesk.SpikeMinimise")
            (work / "before.ppm").write_bytes(nest.screenshot())
            result["before"] = {k: before[k] for k in ("workspace", "at", "size", "floating", "mapped", "hidden")}
            result["focus_before"] = active(nest)
            result["frame_shown_before"] = round(frame_shown(nest), 3)
            ticks_before = ticks(window)
            time.sleep(SETTLE_S)
            result["frames_per_s_shown"] = ticks(window) - ticks_before

            # Each dispatcher is applied before hyprctl answers "ok", so a round trip is the time to minimise (or
            # restore and focus), hyprctl's own start included; the state is checked after each.
            minimise_s, restore_s, answer = [], [], ""
            workspace = before["workspace"]["id"]
            for _ in range(ROUNDS):
                started = time.monotonic()
                answer = dispatch(nest, minimise(address))
                minimise_s.append(time.monotonic() - started)
                if client(nest, "org.neodesk.SpikeMinimise")["workspace"]["name"] != SPECIAL:
                    msg = f"not minimised after {answer!r}"
                    raise RuntimeError(msg)
                started = time.monotonic()
                dispatch(nest, restore(address, workspace))
                dispatch(nest, f"hl.dsp.focus({{ {target} }})")
                restore_s.append(time.monotonic() - started)
                if client(nest, "org.neodesk.SpikeMinimise")["workspace"]["id"] != workspace:
                    msg = "not restored"
                    raise RuntimeError(msg)
            result["minimise_answer"] = answer
            started = time.monotonic()
            nest.hyprctl("version")
            result["hyprctl_round_trip_ms"] = round((time.monotonic() - started) * 1000, 2)
            result["minimise_ms"] = sorted(round(s * 1000, 2) for s in minimise_s)
            result["restore_ms"] = sorted(round(s * 1000, 2) for s in restore_s)

            dispatch(nest, minimise(address))
            time.sleep(SETTLE_S)
            (work / "minimised.ppm").write_bytes(nest.screenshot())
            hidden = client(nest, "org.neodesk.SpikeMinimise")
            result["minimised"] = {k: hidden[k] for k in ("workspace", "at", "size", "floating", "mapped", "hidden")}
            result["listed_while_minimised"] = any(c["address"] == address for c in clients(nest))
            result["focus_while_minimised"] = active(nest)
            result["frame_shown_minimised"] = round(frame_shown(nest), 3)
            ticks_hidden = ticks(window)
            time.sleep(SETTLE_S * 3)
            result["frames_while_minimised_3s"] = ticks(window) - ticks_hidden
            result["window_answer_while_minimised"] = ask(window)
            workspaces = json.loads(nest.hyprctl("workspaces", "-j"))
            result["special_workspace"] = [w for w in workspaces if w["name"] == SPECIAL]
            monitors = json.loads(nest.hyprctl("monitors", "-j"))
            result["special_shown_on_monitor"] = [m["specialWorkspace"] for m in monitors]

            dispatch(nest, restore(address, before["workspace"]["id"]))
            dispatch(nest, f"hl.dsp.focus({{ {target} }})")
            time.sleep(SETTLE_S)
            after = client(nest, "org.neodesk.SpikeMinimise")
            result["after"] = {k: after[k] for k in ("workspace", "at", "size", "floating", "mapped", "hidden")}
            result["focus_after"] = active(nest)
            result["frame_shown_after"] = round(frame_shown(nest), 3)
            result["window_answer_after"] = ask(window)
            result["restored_exactly"] = all(after[k] == before[k] for k in ("workspace", "at", "size", "floating"))
            (work / "after.ppm").write_bytes(nest.screenshot())
            result |= client_request(nest, window, address, before)
        finally:
            for process in (window, other):
                if process.stdin is not None:
                    process.stdin.close()
                try:
                    process.wait(timeout=START_S)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        for name in ("before", "minimised", "after"):
            save_png(work / f"{name}.ppm", SHOTS / f"files-spike-minimise-{name}.png")
    result["load_after"] = idle.load()
    return result


def main(argv: list[str]) -> int:
    """Run the spike and print (or write) what it found."""
    with tempfile.TemporaryDirectory(prefix="spike-minimise-") as folder:
        result = run(Path(folder))
    text = json.dumps(result, indent=2, sort_keys=True)
    if argv:
        Path(argv[0]).write_text(text + "\n", encoding="utf-8")
    print(text)  # noqa: T201 - the spike's report
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
