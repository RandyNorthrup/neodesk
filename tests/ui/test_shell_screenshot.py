# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-ENV-SCREENSHOT: screenshots and screen recording, driven from outside (docs/native/screenshots.md).

The desktop process runs in the headless compositor with a wallpaper whose every pixel differs from its neighbours,
so a picture one pixel off, scaled or from the wrong moment shows. The keys are the native command (``neodesk
screenshot ACTION``, what the bound keys run); the pointer and keyboard are the session's virtual devices; what is
checked is what a person gets: the files in ``~/Pictures/Screenshots``, the clipboard (``wl-paste`` on the session's
compositor), the screen (``grim``, an independent screencopy client), the accessibility tree, and the programs started.
The expected pictures are the screen as ``grim`` copied it at the key, cut where the selection was made.

The screen is copied either into a buffer on the GPU (kept there and shown as it is: the headless compositor rendering
on the GPU, ``gpu=True``) or into shared memory (the compositor rendering in software has no GPU buffers): the
pixel-exact cases run on both, and each checks which one it got (``status``'s ``on_gpu``). A window alone needs
Hyprland's own protocol (toplevel export), which Sway lacks: that case runs on the real Hyprland nested in the headless
Sway; on Sway a window is its frame cut from the frozen screen (the Space case below).
"""

import json
import os
import re
import signal
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path

import pytest

from tests import images
from tests.idle import require_idle
from tests.neodesk import ipc
from tests.ui.fake_hyprland import SIGNATURE, FakeHyprland
from tests.ui.harness import Session
from tests.ui.hyprland_nest import SCALE as NEST_SCALE
from tests.ui.screenshot_measure import CAPTURE_THREAD, thread_switches
from tests.ui.shell_driver import Screen, Shell, extents, running, wait_for
from tests.ui.shell_measure import descendants

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

W, H = 1280, 800
WL_PASTE = "/usr/bin/wl-paste"
SWAYMSG = "/usr/bin/swaymsg"
NAME = re.compile(r"Screenshot \d{4}-\d\d-\d\d at \d\d\.\d\d\.\d\d( \(\d+\))?\.png")
VIDEO_NAME = re.compile(r"Screen Recording \d{4}-\d\d-\d\d at \d\d\.\d\d\.\d\d\.mp4")
TIMES = chr(0xD7)  # the multiplication sign of the size label
THUMBNAIL_S = 5.0  # how long the thumbnail floats
THUMBNAIL_MARGIN = 24
REST_S = 2.0  # watched for wakeups
URGED_AT_MOST_S = 1.0  # well past the 150 ms a copy is urged for
RENDER_NODE = Path("/sys/class/drm/renderD128")
SPARE_S = 3.0  # the start-up work is done: a spare would be there
SETTLE_S = 0.4  # a frame or two for the compositor to show a change
LASSO_STEP_S = 0.15  # between pointer moves of a lasso, so each is its own motion event
VIEWER = "org.neodesk.ImageViewer.desktop"
VIEWER_ENTRY = "[Desktop Entry]\nType=Application\nName=Image Viewer\nExec=/usr/bin/true %F\nMimeType=image/png;\n"


def pattern(width: int, height: int, path: Path, salt: int = 0) -> None:
    """A picture whose every pixel differs from its neighbours (red x, green y, blue the 256-pixel block)."""
    rgb = bytearray()
    for y in range(height):
        for x in range(width):
            rgb += bytes(((x + salt) & 255, y & 255, ((x >> 8) * 40 + (y >> 8) * 7 + salt) & 255))
    images.save_png(width, height, bytes(rgb), path)


def config(wallpaper: Path, extra: str = "") -> str:
    """Animations off (the resting orb stands still) and the patterned wallpaper."""
    return (
        f'[appearance]\nanimations = "off"\n[wallpaper]\nmode = "image"\nimage = "{wallpaper}"\nfit = "fill"\n{extra}'
    )


def size(width: int, height: int) -> str:
    """The size label's text for a picture of ``width`` by ``height`` pixels."""
    return f"{width} {TIMES} {height}"


def status(shell: Shell) -> dict[str, ipc.JsonValue]:
    """What the desktop process says of its screenshots (the ``screenshot`` request's ``status``)."""
    answer = shell.request("screenshot", action="status")
    assert isinstance(answer, dict)
    return answer


def saved_now(shell: Shell) -> list[Path]:
    """The files saved so far."""
    files = status(shell)["saved"]
    assert isinstance(files, list)
    return [Path(str(p)) for p in files]


def saved(shell: Shell, count: int) -> list[Path]:
    """The files saved so far, once there are ``count``."""
    assert wait_for(lambda: len(saved_now(shell)) >= count), f"not saved: {status(shell)}"
    return saved_now(shell)


def rgba(path: Path) -> tuple[int, int, bytes]:
    """A saved PNG's width, height and RGBA pixels (rows without padding)."""
    pixbuf = images.load_png(path)
    width, height, stride = pixbuf.get_width(), pixbuf.get_height(), pixbuf.get_rowstride()
    raw = pixbuf.get_pixels()
    channels = 4 if pixbuf.get_has_alpha() else 3
    out = bytearray()
    for y in range(height):
        row = raw[y * stride : y * stride + width * channels]
        out += row if channels == 4 else b"".join(row[i : i + 3] + b"\xff" for i in range(0, len(row), 3))
    return width, height, bytes(out)


def crop(screen: Screen, box: tuple[int, int, int, int]) -> bytes:
    """The screen's pixels in ``box`` (x, y, width, height) as opaque RGBA."""
    x0, y0, w, h = box
    out = bytearray()
    for y in range(y0, y0 + h):
        start = (y * screen.width + x0) * 3
        row = screen.pixels[start : start + w * 3]
        out += b"".join(row[i : i + 3] + b"\xff" for i in range(0, len(row), 3))
    return bytes(out)


def differing(a: Screen, b: Screen) -> int:
    return sum(1 for i in range(0, len(a.pixels), 3) if a.pixels[i : i + 3] != b.pixels[i : i + 3])


def paste(shell: Shell, *args: str) -> subprocess.CompletedProcess[bytes]:
    """``wl-paste`` on the session's compositor (the session's clipboard, never the owner's)."""
    env = {k: v for k, v in shell.env.items() if k != "LD_PRELOAD"}
    return subprocess.run([WL_PASTE, *args], env=env, capture_output=True, timeout=10, check=False)  # noqa: S603


def pictures(shell: Shell) -> Path:
    return shell.home / "Pictures" / "Screenshots"


def drag(shell: Shell, points: list[tuple[int, int]], pause_s: float = 0.0) -> None:
    """Press at the first point, move through the others, let go at the last."""
    shell.pointer(*points[0])
    shell._input("press left")
    for point in points[1:]:
        if pause_s:
            time.sleep(pause_s)
        shell.pointer(*point)
    time.sleep(pause_s)
    shell._input("release left")


def opened(shell: Shell) -> None:
    """Wait until the overlay is on screen (its first frame drawn: it takes the pointer from then)."""
    assert wait_for(lambda: status(shell)["shown"]), "the overlay did not open"


@pytest.fixture
def wallpaper(tmp_path: Path) -> Path:
    path = tmp_path / "pattern.png"
    pattern(W, H, path)
    return path


ON = ["memory", pytest.param("gpu", marks=pytest.mark.gpu)]  # where the screen is copied to


@pytest.mark.parametrize("copied_to", ON)
def test_nothing_is_captured_until_a_key_and_then_the_whole_screen_is_saved_and_copied(
    tmp_path: Path, wallpaper: Path, copied_to: str
) -> None:
    gpu = copied_to == "gpu"
    with running(tmp_path, config(wallpaper), gpu=gpu) as shell:
        time.sleep(3)  # the start-up work (the screenshot surfaces are made ahead) is done
        assert status(shell)["captures"] == 0, "the screen was copied without a key"
        assert not pictures(shell).exists()
        assert paste(shell, "--list-types").returncode != 0, "something was put on the clipboard"
        expected = shell.screen()
        assert shell.neodesk("screenshot", "screen").returncode == 0
        [path] = saved(shell, 1)
        assert path.parent == pictures(shell)
        assert NAME.fullmatch(path.name), path.name
        width, height, pixels = rgba(path)
        assert (width, height) == (W, H)
        assert pixels == crop(expected, (0, 0, W, H)), "the picture is not the screen at the key, pixel for pixel"
        assert status(shell)["captures"] == 1
        assert status(shell)["on_gpu"] is gpu, "the screen was not copied where this compositor can take it"
        # the picture is on the clipboard, byte for byte the file
        assert paste(shell, "--list-types").stdout.decode().split() == ["image/png"]
        assert paste(shell, "--type", "image/png").stdout == path.read_bytes()
        # and floats bottom right, as a button that opens it
        assert shell.showing(f"{path.name}: open"), "no thumbnail"
        assert path.stat().st_mode & 0o777 == 0o600


def test_the_selection_shows_the_frozen_screen_and_saves_what_was_on_it_at_the_key(
    tmp_path: Path, wallpaper: Path
) -> None:
    changed = tmp_path / "changed.png"
    pattern(W, H, changed, salt=97)
    with running(tmp_path, config(wallpaper)) as shell:
        time.sleep(2)
        before = shell.screen()
        assert shell.neodesk("screenshot", "selection").returncode == 0
        opened(shell)
        assert differing(before, shell.screen()) == 0, "the frozen screen is not the screen at the key"
        # the desktop changes under the overlay: what is shown and saved stays as it was at the key
        shell.configure(config(changed))
        time.sleep(1.5)
        assert differing(before, shell.screen()) == 0
        drag(shell, [(100, 120), (300, 260)])
        time.sleep(SETTLE_S)
        assert shell.showing(size(200, 140)), "the size is not shown"
        # the right edge is moved before it is taken: only that edge moves
        drag(shell, [(300, 200), (341, 200)])
        time.sleep(SETTLE_S)
        assert shell.showing(size(241, 140))
        shell.key("Return")
        [path] = saved(shell, 1)
        width, height, pixels = rgba(path)
        assert (width, height) == (241, 140)
        assert pixels == crop(before, (100, 120, 241, 140))
        assert not status(shell)["open"]
        assert not status(shell)["frozen"], "the frozen pictures were kept"


def still(shell: Shell, output: str) -> Screen:
    """What ``output`` shows once it holds still and no thumbnail floats (a thumbnail is never in a capture)."""
    assert wait_for(lambda: status(shell)["thumbnail"] is None)
    last: list[Screen] = [shell.screen(output)]

    def same() -> bool:
        time.sleep(SETTLE_S)
        last.append(shell.screen(output))
        return last[-1] == last[-2]

    assert wait_for(same), f"{output} never held still"
    return last[-1]


def modes(shell: Shell) -> dict[str, tuple[int, int]]:
    """Each output's size in pixels, as Hyprland reports it."""
    return {m["name"]: (m["width"], m["height"]) for m in json.loads(shell.hyprctl("monitors", "-j"))}


def spares(shell: Shell) -> object:
    """How many outputs have a GPU buffer ready for their next copy (``status``)."""
    return status(shell)["spares"]


@pytest.mark.gpu
def test_each_output_keeps_a_spare_gpu_buffer_and_drops_it_with_the_output(tmp_path: Path) -> None:
    """On Hyprland (nested): one a connected output, used by a copy and then made again, right after a mode change.

    A key then does not wait for 16 MB to be allocated. The second output's mode changes between two captures, so a
    spare of the old size must never be copied into; its removal drops its spare.
    """
    wallpaper = tmp_path / "pattern2.png"
    pattern(2 * W, 2 * H, wallpaper)
    with running(tmp_path, config(wallpaper), hyprland="") as shell:
        assert wait_for(lambda: spares(shell) == 1), status(shell)
        assert shell.hyprctl("output", "create", "headless", "NEST-2").strip() == "ok"
        assert wait_for(lambda: spares(shell) == 2), status(shell)
        for count, mode in enumerate(("1920x1080", "1280x720", "1600x900"), start=1):
            rule = f'hl.monitor({{ output = "NEST-2", mode = "{mode}", position = "1280x0", scale = 1 }})'
            assert shell.hyprctl("eval", rule).strip() == "ok"
            width, height = (int(v) for v in mode.split("x"))
            size = (width, height)
            assert wait_for(lambda size=size: modes(shell).get("NEST-2") == size), modes(shell)  # type: ignore[misc]
            at = (W + size[0] // 2, size[1] // 2)  # on the second output: the one captured
            assert shell.hyprctl("dispatch", f"hl.dsp.cursor.move({{ x = {at[0]}, y = {at[1]} }})").strip() == "ok"
            before = still(shell, "NEST-2")
            shell.neodesk("screenshot", "screen")
            path = saved(shell, count)[-1]
            assert rgba(path) == (width, height, crop(before, (0, 0, width, height))), f"at {mode}, of the new size"
            assert status(shell)["on_gpu"] is True
            assert wait_for(lambda: spares(shell) == 2), "the spares used are not made again"
        assert shell.hyprctl("output", "remove", "NEST-2").strip() == "ok"
        assert wait_for(lambda: spares(shell) == 1), "the spare stays with no output"


def test_without_gpu_buffers_none_is_kept(tmp_path: Path, wallpaper: Path) -> None:
    with running(tmp_path, config(wallpaper)) as shell:  # the compositor renders in software: it takes none
        time.sleep(SPARE_S)
        assert spares(shell) == 0
        shell.neodesk("screenshot", "screen")
        saved(shell, 1)
        assert status(shell)["urged"] == 0, "no GPU copies: there is nothing to raise a clock for"


def gpu_driver() -> str:
    """The kernel driver of the GPU the tests render on."""
    return (RENDER_NODE / "device" / "driver").resolve().name


def hyprland_pid() -> int:
    """The nested Hyprland (the only one this test run can see)."""
    [pid] = [
        pid for pid in descendants(os.getpid()) if Path(f"/proc/{pid}/comm").read_text(encoding="utf-8") == "Hyprland\n"
    ]
    return pid


@pytest.mark.gpu
def test_the_gpu_is_urged_on_for_each_copy_and_for_nothing_else(tmp_path: Path) -> None:
    """On i915 every copy is urged on while the compositor is at it; on any other driver none is, and nothing is said.

    Between keys the capture thread sleeps: not one wakeup, and not for a compositor that never answers either (it is
    stopped here) once the longest a copy is urged for is over.
    """
    wallpaper = tmp_path / "pattern2.png"
    pattern(2 * W, 2 * H, wallpaper)
    with running(tmp_path, config(wallpaper), hyprland="") as shell:
        assert wait_for(lambda: spares(shell) == 1), status(shell)
        each = 1 if gpu_driver() == "i915" else 0
        for count in (1, 2, 3):
            shell.neodesk("screenshot", "screen")
            saved(shell, count)
            assert status(shell)["on_gpu"] is True
            assert status(shell)["urged"] == each * count, "a copy was not urged on as its driver allows"
            assert wait_for(lambda: spares(shell) == 1)
        time.sleep(THUMBNAIL_S + SPARE_S)
        pid = shell.process.pid
        before = thread_switches(pid, CAPTURE_THREAD)
        time.sleep(REST_S)
        assert thread_switches(pid, CAPTURE_THREAD) == before, "the capture thread woke with no key pressed"
        compositor = hyprland_pid()
        os.kill(compositor, signal.SIGSTOP)
        try:
            shell.neodesk("screenshot", "screen")
            time.sleep(URGED_AT_MOST_S)
            before = thread_switches(pid, CAPTURE_THREAD)
            time.sleep(REST_S)
            woken = thread_switches(pid, CAPTURE_THREAD) - before
        finally:
            os.kill(compositor, signal.SIGCONT)
        assert woken == 0, "the capture thread keeps waking for a compositor that does not answer"
        saved(shell, 4)


def test_esc_cancels_and_saves_nothing(tmp_path: Path, wallpaper: Path) -> None:
    with running(tmp_path, config(wallpaper)) as shell:
        shell.neodesk("screenshot", "selection")
        opened(shell)
        drag(shell, [(100, 100), (200, 200)])
        shell.key("Escape")
        assert wait_for(lambda: not status(shell)["open"])
        assert not pictures(shell).exists()
        assert not status(shell)["frozen"]
        # the same key again closes it too
        shell.neodesk("screenshot", "selection")
        opened(shell)
        shell.neodesk("screenshot", "selection")
        assert wait_for(lambda: not status(shell)["open"])
        assert not pictures(shell).exists()


def scale_two(session: Session) -> None:
    sock = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    subprocess.run(  # noqa: S603
        [SWAYMSG, "-s", str(sock), "output", "HEADLESS-1", "mode", "2560x1600", "scale", "2"],
        env=session.env,
        check=True,
        capture_output=True,
    )


@pytest.mark.parametrize("copied_to", ON)
def test_a_region_at_scale_two_is_its_device_pixels(tmp_path: Path, copied_to: str) -> None:
    gpu = copied_to == "gpu"
    wallpaper = tmp_path / "pattern2.png"
    pattern(2 * W, 2 * H, wallpaper)
    with running(tmp_path, config(wallpaper), prepare=scale_two, gpu=gpu) as shell:
        time.sleep(2)
        before = shell.screen()
        assert (before.width, before.height) == (2 * W, 2 * H)
        shell.neodesk("screenshot", "selection")
        opened(shell)
        assert differing(before, shell.screen()) == 0, "at scale 2 the frozen screen is not the screen, pixel for pixel"
        # the pointer's positions are logical pixels: (101, 77) to (300, 230) is 398 x 306 device pixels
        drag(shell, [(101, 77), (300, 230)])
        time.sleep(SETTLE_S)
        assert shell.showing(size(398, 306)), "the size is not given in the picture's pixels"
        shell.key("Return")
        [path] = saved(shell, 1)
        width, height, pixels = rgba(path)
        assert (width, height) == (398, 306)
        assert pixels == crop(before, (202, 154, 398, 306))
        assert status(shell)["on_gpu"] is gpu


WINDOWS = [  # address, workspace, at, size, floating, focus order
    ("0xfloat", 1, (200, 150), (400, 300), True, 1),
    ("0xtiled", 1, (0, 0), (640, 800), False, 0),
    ("0xhidden", 2, (700, 100), (300, 300), False, 2),
]


def windows_answer(cursor: tuple[int, int]) -> object:
    def answer(request: str) -> bytes:
        if request == "j/clients":
            return json.dumps([
                {"address": a, "title": a, "class": "app", "mapped": True, "hidden": False,
                 "workspace": {"id": ws, "name": str(ws)}, "at": list(at), "size": list(size),
                 "floating": floating, "pinned": False, "focusHistoryID": order}
                for a, ws, at, size, floating, order in WINDOWS
            ]).encode()  # fmt: skip
        if request in {"j/monitors", "j/monitors all"}:
            return json.dumps([{
                "name": "HEADLESS-1", "description": "", "width": W, "height": H, "refreshRate": 60.0, "x": 0, "y": 0,
                "scale": 1.0, "transform": 0, "focused": True, "disabled": False, "availableModes": [],
                "activeWorkspace": {"id": 1}, "specialWorkspace": {"id": 0},
            }]).encode()  # fmt: skip
        if request == "j/activewindow":
            return b'{"address": "0xtiled"}'
        if request == "j/cursorpos":
            return json.dumps({"x": cursor[0], "y": cursor[1]}).encode()
        return b"[]" if request.startswith("j/") else b"ok"

    return answer


@pytest.fixture
def hyprland() -> Iterator[list[FakeHyprland]]:
    made: list[FakeHyprland] = []
    yield made
    for fake in made:
        fake.close()


def test_space_picks_a_window_and_its_frame_is_saved_and_the_window_key_takes_the_focused_one(
    tmp_path: Path, wallpaper: Path, hyprland: list[FakeHyprland]
) -> None:
    def prepare(session: Session) -> None:
        hyprland.append(FakeHyprland(session.runtime_dir, windows_answer((900, 600))))  # type: ignore[arg-type]

    env = {"HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE}
    with running(tmp_path, config(wallpaper), extra_env=env, prepare=prepare) as shell:
        time.sleep(2)
        before = shell.screen()
        shell.neodesk("screenshot", "selection")
        opened(shell)
        shell.key("space")
        shell.pointer(300, 250)  # over the floating window, which is over the tiled one
        time.sleep(SETTLE_S)
        assert differing(before, shell.screen()) > 0, "the window under the pointer is not shown picked"
        shell.click(300, 250)
        [path] = saved(shell, 1)
        assert rgba(path) == (400, 300, crop(before, (200, 150, 400, 300)))
        # the window key: the focused window, wherever the pointer is
        shell.neodesk("screenshot", "window")
        paths = saved(shell, 2)
        assert rgba(paths[1]) == (640, 800, crop(before, (0, 0, 640, 800)))


def inside(points: list[tuple[int, int]], x: float, y: float) -> bool:
    """Whether (x, y) is inside the closed outline by non-zero winding (a point on a crossing counts as past it)."""
    winding = 0
    for (ax, ay), (bx, by) in zip(points, points[1:] + points[:1], strict=True):
        if ay <= y < by and ax + (y - ay) * (bx - ax) / (by - ay) <= x:
            winding += 1
        elif by <= y < ay and ax + (y - ay) * (bx - ax) / (by - ay) <= x:
            winding -= 1
    return winding != 0


# The nested Hyprland: windows without rounded corners (the screen then shows exactly the window's own pixels).
NEST_CONFIG = "hl.config({ decoration = { rounding = 0 } })\n"
WINDOW_A = ("org.neodesk.TestWindowA", (100, 100), (400, 300), 0)  # class, at, size (logical pixels), pattern salt
WINDOW_B = ("org.neodesk.TestWindowB", (350, 250), (300, 200), 99)
PANEL = (120, 120, 200, 100)  # a panel over window A: x, y, width, height


def show(shell: Shell, *args: str) -> subprocess.Popen[str]:
    """A test window or panel (tests/ui/pictured_windows.py), once it is mapped."""
    client = subprocess.Popen(  # noqa: S603 - our interpreter and our own test client
        [sys.executable, "-m", "tests.ui.pictured_windows", *args],
        env=shell.env | {"PYTHONPATH": f"{Path(__file__).parents[2]}:{Path(__file__).parents[2] / 'src'}"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    assert client.stdout is not None
    assert client.stdout.readline().strip() == "ready", f"{args} did not start"
    return client


def client_of(shell: Shell, klass: str) -> dict[str, object]:
    """Hyprland's record of the window of ``klass``."""
    found = [c for c in json.loads(shell.hyprctl("clients", "-j")) if c["class"] == klass]
    assert len(found) == 1, found
    window: dict[str, object] = found[0]
    return window


def place(shell: Shell, klass: str, at: tuple[int, int], size: tuple[int, int]) -> str:
    """Float the window of ``klass`` at ``at`` with ``size`` and focus it (on top); its address."""
    assert wait_for(lambda: any(c["class"] == klass for c in json.loads(shell.hyprctl("clients", "-j"))))
    address = str(client_of(shell, klass)["address"])
    target = f'window = "address:{address}"'
    for code in (
        f'hl.dsp.window.float({{ action = "enable", {target} }})',
        f"hl.dsp.window.resize({{ x = {size[0]}, y = {size[1]}, {target} }})",
        f"hl.dsp.window.move({{ x = {at[0]}, y = {at[1]}, {target} }})",
        f"hl.dsp.focus({{ {target} }})",
    ):
        assert shell.hyprctl("dispatch", code).strip() == "ok", code
    assert wait_for(lambda: (client_of(shell, klass)["at"], client_of(shell, klass)["size"]) == (list(at), list(size)))
    return address


def device_box(at: tuple[int, int], size: tuple[int, int]) -> tuple[int, int, int, int]:
    """A box in logical pixels as the nested Hyprland's device pixels."""
    return at[0] * NEST_SCALE, at[1] * NEST_SCALE, size[0] * NEST_SCALE, size[1] * NEST_SCALE


@pytest.mark.gpu
def test_a_window_is_captured_alone_where_another_window_or_a_panel_covers_it(tmp_path: Path) -> None:
    """On Hyprland a window's picture is that window's own contents (toplevel export), as on macOS.

    Window A is photographed by an independent client (grim) while nothing covers it: that is what its capture must be,
    pixel for pixel at scale 2. Then window B is put over part of it, and Space picks A on the frozen screen; then a
    panel (the top layer, as the bar and the dock are) covers part of A while A has the focus, and the window key takes
    it. Both pictures are A alone.
    """
    wallpaper = tmp_path / "pattern2.png"
    pattern(2 * W, 2 * H, wallpaper)
    clients: list[subprocess.Popen[str]] = []
    with running(tmp_path, config(wallpaper), hyprland=NEST_CONFIG) as shell:
        try:
            klass_a, at_a, size_a, salt_a = WINDOW_A
            clients.append(show(shell, "window", klass_a, str(size_a[0]), str(size_a[1]), str(salt_a)))
            address_a = place(shell, klass_a, at_a, size_a)
            time.sleep(SETTLE_S)
            alone = crop(shell.screen(), device_box(at_a, size_a))  # A, nothing over it
            klass_b, at_b, size_b, salt_b = WINDOW_B
            clients.append(show(shell, "window", klass_b, str(size_b[0]), str(size_b[1]), str(salt_b)))
            place(shell, klass_b, at_b, size_b)
            time.sleep(SETTLE_S)
            assert crop(shell.screen(), device_box(at_a, size_a)) != alone, "window B does not cover A"

            shell.neodesk("screenshot", "selection")
            opened(shell)
            shell.key("space")
            shell.click(at_a[0] + 20, at_a[1] + 20)  # on A, away from B
            [first] = saved(shell, 1)
            assert rgba(first) == (size_a[0] * NEST_SCALE, size_a[1] * NEST_SCALE, alone), "B is in A's picture"
            assert status(shell)["windows_alone"] == 1

            clients.append(show(shell, "panel", *(str(v) for v in PANEL)))
            assert shell.hyprctl("dispatch", f'hl.dsp.focus({{ window = "address:{address_a}" }})').strip() == "ok"
            assert wait_for(lambda: json.loads(shell.hyprctl("activewindow", "-j")).get("class") == klass_a)
            time.sleep(SETTLE_S)
            assert crop(shell.screen(), device_box(at_a, size_a)) != alone, "the panel does not cover A"
            shell.neodesk("screenshot", "window")
            second = saved(shell, 2)[1]
            assert rgba(second) == (size_a[0] * NEST_SCALE, size_a[1] * NEST_SCALE, alone), "the panel is in it"
            assert status(shell)["windows_alone"] == 2
        finally:
            for client in clients:
                client.terminate()
                client.wait(timeout=10)


def test_a_freehand_lasso_is_cut_to_its_outline_and_transparent_outside(tmp_path: Path, wallpaper: Path) -> None:
    with running(tmp_path, config(wallpaper)) as shell:
        time.sleep(2)
        before = shell.screen()
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        assert shell.act("Capture Freehand Selection")
        time.sleep(SETTLE_S)
        outline = [(300, 200), (500, 260), (420, 420), (320, 380)]
        drag(shell, outline, pause_s=LASSO_STEP_S)
        [path] = saved(shell, 1)
        width, height, pixels = rgba(path)
        assert (width, height) == (200, 220), "the picture is the outline's bounding box"
        kept = 0
        for y in range(height):
            for x in range(width):
                at = (y * width + x) * 4
                if inside(outline, 300 + x + 0.5, 200 + y + 0.5):
                    assert pixels[at : at + 4] == crop(before, (300 + x, 200 + y, 1, 1)), (x, y)
                    kept += 1
                else:
                    assert pixels[at : at + 4] == b"\0\0\0\0", f"{x},{y} is outside the outline but not transparent"
        assert kept > 0


def test_the_toolbar_names_every_control_takes_the_whole_screen_and_remembers_the_sound(
    tmp_path: Path, wallpaper: Path
) -> None:
    with running(tmp_path, config(wallpaper)) as shell:
        time.sleep(2)
        before = shell.screen()
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        names = {str(n["name"]) for n in shell.tree() if n["showing"]}
        for control in (
            "Screenshot toolbar", "Close", "Capture Entire Screen", "Capture Selected Window",
            "Capture Selected Portion", "Capture Freehand Selection", "Record Entire Screen", "Record Selected Window",
            "Record Selected Portion", "Options", "Capture",
        ):  # fmt: skip
            assert control in names, f"{control} has no name: {sorted(names)}"
        assert shell.act("Options")
        time.sleep(SETTLE_S)
        # the menu opens on the sound chosen (None); the keyboard goes down two choices and takes it
        assert shell.showing("Sound: None", "radio button")[0]["focused"]
        shell.key("Down", "Down", "space")
        assert wait_for(lambda: 'sound = "microphone"' in shell.config_file.read_text(encoding="utf-8"))
        shell.key("Escape")  # closes the menu
        assert wait_for(lambda: not shell.showing("Sound: None")), "the menu stays"
        assert shell.act("Capture Entire Screen")
        assert wait_for(lambda: bool(shell.showing("Capture", "push button")))
        assert shell.act("Capture")
        [path] = saved(shell, 1)
        assert rgba(path) == (W, H, crop(before, (0, 0, W, H))), "the toolbar is not in the picture"
        # the toolbar key opens it again with the choice kept, and closes it
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        shell.neodesk("screenshot", "toolbar")
        assert wait_for(lambda: not status(shell)["open"])


def test_the_thumbnail_opens_the_picture_goes_by_itself_and_never_gets_into_the_next_capture(
    tmp_path: Path, wallpaper: Path
) -> None:
    with running(tmp_path, config(wallpaper), apps={VIEWER: VIEWER_ENTRY}) as shell:
        time.sleep(2)
        before = shell.screen()
        shell.neodesk("screenshot", "screen")
        [first] = saved(shell, 1)
        assert wait_for(lambda: shell.showing(f"{first.name}: open"))
        # the next capture while it floats: it is not in the picture
        shell.neodesk("screenshot", "screen")
        second = saved(shell, 2)[1]
        assert rgba(second) == (W, H, crop(before, (0, 0, W, H))), "the floating thumbnail is in the next capture"
        [node] = shell.showing(f"{second.name}: open")
        _, _, width, height = extents(node)
        shell.click(W - THUMBNAIL_MARGIN - width // 2, H - THUMBNAIL_MARGIN - height // 2)
        assert wait_for(lambda: any(second.as_posix() in line for line in map(" ".join, shell.launches())))
        [launch] = [line for line in shell.launches() if second.as_posix() in line]
        assert launch[-4:-1] == ["gio", "launch", str(shell.data / "applications" / VIEWER)], launch
        assert status(shell)["thumbnail"] is None, "the thumbnail stays after opening"
        # a third floats, and goes by itself after a few seconds; the file stays
        shell.neodesk("screenshot", "screen")
        third = saved(shell, 3)[2]
        assert status(shell)["thumbnail"] == str(third)
        time.sleep(THUMBNAIL_S + 1)
        assert status(shell)["thumbnail"] is None
        assert third.exists()


def test_a_swipe_to_the_right_discards_the_capture_and_takes_it_off_the_clipboard(
    tmp_path: Path, wallpaper: Path
) -> None:
    with running(tmp_path, config(wallpaper)) as shell:
        time.sleep(2)
        shell.neodesk("screenshot", "screen")
        [path] = saved(shell, 1)
        assert paste(shell, "--list-types").returncode == 0
        [node] = shell.showing(f"{path.name}: open")
        _, _, width, height = extents(node)
        shell.pointer(W - THUMBNAIL_MARGIN - width // 2, H - THUMBNAIL_MARGIN - height // 2)
        shell._input("swipe 120")
        assert wait_for(lambda: not path.exists()), "the swiped capture was not deleted"
        assert status(shell)["thumbnail"] is None
        assert wait_for(lambda: paste(shell, "--list-types").returncode != 0), "the clipboard still holds it"
        assert status(shell)["saved"] == []


def test_dragging_the_thumbnail_drops_the_file_into_an_app(tmp_path: Path, wallpaper: Path) -> None:
    record = tmp_path / "dropped"
    with running(tmp_path, config(wallpaper)) as shell:
        app = subprocess.Popen(  # noqa: S603 - our interpreter and our own test app
            [sys.executable, "-m", "tests.ui.drop_target", str(record)],
            env=shell.env | {"PYTHONPATH": f"{Path(__file__).parents[2]}"},
            stdout=subprocess.PIPE,
            text=True,
        )
        try:
            assert app.stdout is not None
            assert app.stdout.readline().strip() == "ready"
            time.sleep(1)
            shell.neodesk("screenshot", "screen")
            [path] = saved(shell, 1)
            [node] = shell.showing(f"{path.name}: open")
            _, _, width, height = extents(node)
            start = (W - THUMBNAIL_MARGIN - width // 2, H - THUMBNAIL_MARGIN - height // 2)
            drag(shell, [start, (start[0] - 20, start[1] - 20), (700, 400), (640, 400)], pause_s=0.2)
            assert wait_for(lambda: record.exists() and path.as_uri() in record.read_text(encoding="utf-8"), 10)
            assert path.exists(), "a drop copies the file: it stays"
        finally:
            app.terminate()
            app.wait(timeout=10)


RECORDER = """#!/usr/bin/env python3
import json, signal, sys, time
with open({record!r}, "a") as out:
    out.write(json.dumps(["wf-recorder", *sys.argv[1:]]) + "\\n")
path = sys.argv[sys.argv.index("-f") + 1]
def stop(*_):
    with open(path, "w") as video:
        video.write("video")
    sys.exit(0)
signal.signal(signal.SIGINT, stop)
while True:
    time.sleep(0.1)
"""
FFMPEG = """#!/usr/bin/env python3
import json, signal, sys, time
with open({record!r}, "a") as out:
    out.write(json.dumps(["ffmpeg", *sys.argv[1:]]) + "\\n")
path = sys.argv[-1]
if "-filter_complex" in sys.argv:
    inputs = [open(sys.argv[i + 1]).read() for i, word in enumerate(sys.argv) if word == "-i"]
    with open(path, "w") as mixed:
        mixed.write("+".join(inputs))
    sys.exit(0)
def stop(*_):
    with open(path, "w") as sound:
        sound.write("microphone")
    sys.exit(0)
signal.signal(signal.SIGINT, stop)
while True:
    time.sleep(0.1)
"""


def started(record: Path) -> list[list[str]]:
    return [json.loads(line) for line in record.read_text(encoding="utf-8").splitlines()] if record.exists() else []


def test_a_region_is_recorded_with_both_sounds_shown_in_the_bar_file_and_stopped_by_the_toolbar_key(
    tmp_path: Path, wallpaper: Path
) -> None:
    record = tmp_path / "programs"
    programs = {"wf-recorder": RECORDER.format(record=str(record)), "ffmpeg": FFMPEG.format(record=str(record))}
    with running(tmp_path, config(wallpaper, '[screenshots]\nsound = "both"\n'), programs=programs) as shell:
        state = shell.session.runtime_dir / "neodesk-recording.json"
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        assert shell.act("Record Selected Portion")
        assert wait_for(lambda: shell.showing("Record")), "the button does not say it records"
        assert shell.act("Record")
        assert wait_for(lambda: len(started(record)) == 2), started(record)
        # each program writes its own line as it starts: in either order
        microphone, recorder = sorted(started(record), key=lambda words: words[0])  # ffmpeg, wf-recorder
        # the toolbar's first region is the middle half of the screen
        assert recorder[recorder.index("-g") + 1] == "320,200 640x400"
        assert "--audio=@DEFAULT_MONITOR@" in recorder
        assert microphone[microphone.index("-i") + 1] == "@DEFAULT_SOURCE@"
        assert wait_for(state.exists), "the bar is not told a recording runs"
        assert json.loads(state.read_text(encoding="utf-8"))["started"] > 0
        assert not status(shell)["open"], "the overlay must be gone before the recording starts"
        shell.neodesk("screenshot", "toolbar")  # the toolbar key stops it
        assert wait_for(lambda: not state.exists())
        [path] = saved(shell, 1)
        assert path.parent == pictures(shell)
        assert VIDEO_NAME.fullmatch(path.name), path.name
        assert path.read_text(encoding="utf-8") == "video+microphone", "the microphone is not mixed in"
        assert [p.name for p in pictures(shell).iterdir()] == [path.name], "a part was left behind"
        mix = started(record)[2]
        assert "amix=inputs=2:duration=first:normalize=0" in " ".join(mix)
        assert status(shell)["recording"] is None
        assert wait_for(lambda: shell.showing(f"{path.name}: open")), "no thumbnail for the recording"


@pytest.mark.parametrize(
    ("sound", "audio"), [("none", None), ("system", "@DEFAULT_MONITOR@"), ("microphone", "@DEFAULT_SOURCE@")]
)
def test_a_screen_is_recorded_with_the_sound_chosen(
    tmp_path: Path, wallpaper: Path, sound: str, audio: str | None
) -> None:
    record = tmp_path / "programs"
    programs = {"wf-recorder": RECORDER.format(record=str(record)), "ffmpeg": FFMPEG.format(record=str(record))}
    with running(tmp_path, config(wallpaper, f'[screenshots]\nsound = "{sound}"\n'), programs=programs) as shell:
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        assert shell.act("Record Entire Screen")
        assert wait_for(lambda: shell.showing("Record"))
        assert shell.act("Record")
        assert wait_for(lambda: len(started(record)) == 1)
        [recorder] = started(record)
        assert recorder[recorder.index("-o") + 1] == "HEADLESS-1"
        assert [w for w in recorder if w.startswith("--audio")] == ([f"--audio={audio}"] if audio else [])
        assert shell.neodesk("screenshot", "stop").returncode == 0
        [path] = saved(shell, 1)
        assert path.read_text(encoding="utf-8") == "video"
        assert len(started(record)) == 1, "nothing else is started for one sound"


def test_a_real_recording_of_the_screen_is_a_video_of_it(tmp_path: Path, wallpaper: Path) -> None:
    with running(tmp_path, config(wallpaper)) as shell:
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        assert shell.act("Record Entire Screen")
        assert wait_for(lambda: shell.showing("Record"))
        assert shell.act("Record")
        state = shell.session.runtime_dir / "neodesk-recording.json"
        assert wait_for(state.exists)
        time.sleep(2)
        shell.neodesk("screenshot", "stop")
        [path] = saved(shell, 1)
        probe = subprocess.run(  # noqa: S603
            [
                "/usr/bin/ffprobe",
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,width,height",
                "-of",
                "json",
                str(path),
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        streams = json.loads(probe.stdout)["streams"]
        assert {"codec_type": "video", "width": W, "height": H} in streams, streams


def two_outputs(session: Session, scale: str = "1") -> None:
    sock = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    sway = [SWAYMSG, "-s", str(sock)]
    subprocess.run([*sway, "create_output"], env=session.env, check=True, capture_output=True)  # noqa: S603
    mode = "1280x800" if scale == "1" else "2560x1600"
    subprocess.run(  # noqa: S603
        [*sway, "output", "HEADLESS-2", "mode", mode, "scale", scale, "position", "1280", "0"],
        env=session.env,
        check=True,
        capture_output=True,
    )


def output_x(shell: Shell, name: str) -> int:
    """Where Sway put the output ``name``: its left edge, logical pixels."""
    sock = next(shell.session.runtime_dir.glob("sway-ipc.*.sock"))
    answer = subprocess.run(  # noqa: S603
        [SWAYMSG, "-s", str(sock), "-t", "get_outputs"], env=shell.session.env, check=True, capture_output=True
    )
    [output] = [o for o in json.loads(answer.stdout) if o["name"] == name]
    return int(output["rect"]["x"])


@pytest.mark.parametrize("copied_to", ON)
def test_a_region_across_two_outputs_has_each_outputs_own_pixels(tmp_path: Path, copied_to: str) -> None:
    gpu = copied_to == "gpu"
    wallpaper = tmp_path / "pattern.png"
    pattern(W, H, wallpaper)
    with running(tmp_path, config(wallpaper), prepare=two_outputs, gpu=gpu) as shell:
        shell._input(f"extent {2 * W} {H}")
        time.sleep(2)
        left, right = shell.screen("HEADLESS-1"), shell.screen("HEADLESS-2")
        shell.neodesk("screenshot", "selection")
        opened(shell)
        drag(shell, [(1180, 300), (1430, 450)])  # from the first output onto the second
        time.sleep(SETTLE_S)
        assert shell.showing(size(250, 150))
        shell.key("Return")
        [path] = saved(shell, 1)
        width, height, pixels = rgba(path)
        assert (width, height) == (250, 150)
        for y in range(150):
            row = pixels[y * 250 * 4 : (y + 1) * 250 * 4]
            assert row[: 100 * 4] == crop(left, (1180, 300 + y, 100, 1)), f"row {y}, the first output"
            assert row[100 * 4 :] == crop(right, (0, 300 + y, 150, 1)), f"row {y}, the second output"
        assert status(shell)["on_gpu"] is gpu


@pytest.mark.parametrize("copied_to", ON)
def test_across_outputs_of_different_scales_the_lower_one_is_enlarged(tmp_path: Path, copied_to: str) -> None:
    gpu = copied_to == "gpu"
    wallpaper = tmp_path / "pattern.png"
    pattern(W, H, wallpaper)
    with running(tmp_path, config(wallpaper), prepare=lambda s: two_outputs(s, "2"), gpu=gpu) as shell:
        shell._input(f"extent {2 * W} {H}")
        time.sleep(2)
        left, right = shell.screen("HEADLESS-1"), shell.screen("HEADLESS-2")
        shell.neodesk("screenshot", "selection")
        opened(shell)
        drag(shell, [(1230, 300), (1330, 340)])
        time.sleep(SETTLE_S)
        assert shell.showing(size(200, 80)), "the picture is made at the higher scale"
        shell.key("Return")
        [path] = saved(shell, 1)
        width, height, pixels = rgba(path)
        assert (width, height) == (200, 80)
        for y in range(80):
            row = pixels[y * 200 * 4 : (y + 1) * 200 * 4]
            doubled = b"".join(crop(left, (1230 + x // 2, 300 + y // 2, 1, 1)) for x in range(100))
            assert row[: 100 * 4] == doubled, f"row {y}: the first output's pixels, each twice as large"
            assert row[100 * 4 :] == crop(right, (0, 600 + y, 100, 1)), f"row {y}: the second output's own pixels"
        assert status(shell)["on_gpu"] is gpu


@pytest.mark.parametrize("copied_to", ON)
def test_all_screens_saves_one_picture_per_screen_each_at_its_own_scale(tmp_path: Path, copied_to: str) -> None:
    """As macOS does with several displays: one file per screen, numbered (1), (2)… left to right."""
    gpu = copied_to == "gpu"
    wallpaper = tmp_path / "pattern.png"
    pattern(W, H, wallpaper)
    with running(tmp_path, config(wallpaper), prepare=lambda s: two_outputs(s, "2"), gpu=gpu) as shell:
        shell._input(f"extent {2 * W} {H}")
        time.sleep(2)
        pictures_of = {name: shell.screen(name) for name in ("HEADLESS-1", "HEADLESS-2")}
        assert (pictures_of["HEADLESS-2"].width, pictures_of["HEADLESS-2"].height) == (2 * W, 2 * H), "at scale 2"
        # numbered left to right as Sway laid them out (it may move the first output when the second is made)
        order = sorted(pictures_of, key=lambda name: output_x(shell, name))
        shell.neodesk("screenshot", "toolbar")
        opened(shell)
        assert shell.act("Options")
        time.sleep(SETTLE_S)
        # the menu opens on the sound chosen; past the four sounds and "the screen under the pointer" is "all screens"
        assert shell.showing("Sound: None", "radio button")[0]["focused"]
        shell.key("Down", "Down", "Down", "Down", "Down", "space")
        assert wait_for(lambda: shell.showing("Screens: all screens")[0]["checked"]), "all screens is not chosen"
        shell.key("Escape")  # closes the menu
        assert wait_for(lambda: not shell.showing("Sound: None")), "the menu stays"
        assert shell.act("Capture Entire Screen")
        assert wait_for(lambda: bool(shell.showing("Capture", "push button")))
        assert shell.act("Capture")
        paths = saved(shell, 2)
        assert len(paths) == 2, paths
        first, second = sorted(paths, key=lambda p: p.name)
        assert first.name.endswith(" (1).png"), first.name
        assert second.name.endswith(" (2).png"), second.name
        assert first.name.removesuffix(" (1).png") == second.name.removesuffix(" (2).png"), "named for one key"
        assert NAME.fullmatch(first.name)
        assert NAME.fullmatch(second.name)
        for path, name in zip((first, second), order, strict=True):
            screen = pictures_of[name]
            expected = (screen.width, screen.height, crop(screen, (0, 0, screen.width, screen.height)))
            assert rgba(path) == expected, f"{path.name} is not {name} at its own scale, pixel for pixel"
        assert status(shell)["on_gpu"] is gpu
        # the clipboard and the thumbnail have one of them: the pointer's screen's
        assert paste(shell, "--type", "image/png").stdout in {first.read_bytes(), second.read_bytes()}


GSK_COMPILED = re.compile(r"Gsk-Message: [0-9:.]+: (vertex|fragment) \d+, (\w+):")
BEGAN = re.compile(r"the compositor began its copy after ([\d.]+) ms")
COPIED = re.compile(r"copied by the compositor after ([\d.]+) ms")
PAUSE_S = 35.0  # GTK collects what it has not used for 15 s at a check every 15 s: gone after 30 s at most


@pytest.mark.gpu
def test_a_key_long_after_start_makes_no_gl_program_in_its_first_frame(tmp_path: Path, wallpaper: Path) -> None:
    """A key long after the start-up work compiles no GL program in its first frame.

    The overlay's and the toolbar's drawings are made ahead, and GTK keeps what they made: a key after a pause longer
    than GTK's default 15 s compiles nothing (``GSK_DEBUG=shaders`` logs every program GTK compiles).

    Not a timing: what is counted is the programs compiled, which is what a first frame waited for.
    """
    env = {"GSK_DEBUG": "shaders", "NEODESK_TRACE": "1"}
    with running(tmp_path, config(wallpaper), gpu=True, extra_env=env, prepare=scale_two) as shell:
        assert wait_for(lambda: "warm-up: screenshots: a GPU picture drawn" in shell.output()), "not made ahead"
        made_ahead = len(GSK_COMPILED.findall(shell.output()))
        time.sleep(PAUSE_S)
        assert len(GSK_COMPILED.findall(shell.output())) == made_ahead, "programs were made after the start-up work"
        assert made_ahead > 0, "GTK logged no program: the check would see nothing"
        for action in ("selection", "toolbar"):
            shell.neodesk("screenshot", action)
            opened(shell)
            shell.key("Escape")
            assert wait_for(lambda: not status(shell)["open"])
        compiled = GSK_COMPILED.findall(shell.output())[made_ahead:]
        assert compiled == [], f"the first frames after a pause compiled {sorted({name for _, name in compiled})}"


@pytest.mark.gpu
def test_the_trace_splits_a_copy_where_hyprland_began_it(tmp_path: Path) -> None:
    """Hyprland's ``ready`` carries when it began the copy (its redraw and commit done): the trace says so.

    Not a timing: that the time lies between the asking and the copy's being ready, on the same clock, every time.
    """
    wallpaper = tmp_path / "pattern2.png"
    pattern(2 * W, 2 * H, wallpaper)
    with running(tmp_path, config(wallpaper), hyprland="", extra_env={"NEODESK_TRACE": "1"}) as shell:
        assert wait_for(lambda: spares(shell) == 1), status(shell)
        for count in (1, 2, 3):
            shell.neodesk("screenshot", "screen")
            saved(shell, count)
            assert wait_for(lambda: spares(shell) == 1)
        assert wait_for(lambda: len(COPIED.findall(shell.output())) == 3), shell.output()
        began = [float(ms) for ms in BEGAN.findall(shell.output())]
        copied = [float(ms) for ms in COPIED.findall(shell.output())]
        assert len(began) == 3, "the trace does not say when Hyprland began each copy"
        assert all(0 < b <= c for b, c in zip(began, copied, strict=True)), (began, copied)
        assert "on another clock" not in shell.output()


@pytest.mark.gpu
def test_a_nest_stopped_right_after_a_copy_does_not_crash(tmp_path: Path) -> None:
    """Hyprland 0.57.1 crashes as it exits within 500 ms of a copy: the nest waits that out, and says it if not.

    The process is killed as soon as its copy is made: nothing else comes between the copy and the nest's end. (A copy
    by ``grim`` does not do it: it uses another protocol, whose share ends with the client.)
    """
    with running(tmp_path, "", hyprland="", a11y=False, extra_env={"NEODESK_TRACE": "1"}) as shell:
        assert wait_for(lambda: spares(shell) == 1), status(shell)
        shell.neodesk("screenshot", "screen")
        assert wait_for(lambda: COPIED.search(shell.output()) is not None), shell.output()
        shell.process.kill()


@pytest.mark.gpu
def test_the_key_reaches_the_overlay_within_50_ms_every_time(tmp_path: Path, wallpaper: Path) -> None:
    require_idle("the key-to-overlay time")
    with running(tmp_path, config(wallpaper), gpu=True) as shell:
        time.sleep(3)
        for _ in range(10):
            shell.neodesk("screenshot", "selection")
            opened(shell)
            shell.key("Escape")
            assert wait_for(lambda: not status(shell)["open"])
        stats = shell.request("stats")
        assert isinstance(stats, dict)
        latency = stats["latency"]
        assert isinstance(latency, dict)
        figures = latency["screenshot"]
        assert isinstance(figures, dict)
        assert figures["count"] == 10
        p95 = figures["p95_ms"]
        assert isinstance(p95, float)
        assert p95 <= 50.0, figures


def test_the_window_key_without_a_focused_window_says_so_and_saves_nothing(tmp_path: Path, wallpaper: Path) -> None:
    with running(tmp_path, config(wallpaper)) as shell:  # no Hyprland: no windows are known
        shell.neodesk("screenshot", "window")
        assert wait_for(lambda: status(shell)["problem"] is not None)
        assert status(shell)["problem"] == "no focused window on screen to capture"
        assert not pictures(shell).exists()
        assert not status(shell)["frozen"]
        assert paste(shell, "--list-types").returncode != 0
