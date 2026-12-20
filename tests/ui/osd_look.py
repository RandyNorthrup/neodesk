# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The key OSD's cards in a headless Sway at 2x (the owner's scale), photographed one by one.

Every state is set up outside the OSD (the light files, the test's PipeWire, the mock player) and then one action is
sent, exactly as a key press sends it; the card is photographed once it is on screen. ``capture`` drives whatever
answers the actions (NeoDesk's warm host, or desktop-osd for the reference pictures), so both are photographed in
the same states.
"""

import os
import shutil
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from tests.ui import osd_services
from tests.ui.harness import Session

SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
GRIM = "/usr/bin/grim"
WPCTL = "/usr/bin/wpctl"  # only against the test's own PipeWire, to set a state up
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
PIPEWIRE_CONFIG = Path(__file__).parents[1] / "fixtures" / "pipewire" / "null-sink.conf"
SCALE_2X = "output * scale 2 resolution 2560x1600"
CARD_REGION = "900,0 380x140"  # the top-right corner, in logical pixels: the card and its margins
# GTK's cairo renderer: with the test's software GL (llvmpipe) every new kind of drawing first compiles shaders, for
# seconds on a loaded machine, while the process answers nothing (a key's command gives up after 2 s) and the card's
# 1.6 s can pass before its first frame. The prototype and NeoDesk are compared through the same renderer.
RENDERER = {"GSK_RENDERER": "cairo"}
FRAME_S = 0.25  # between screenshots while waiting for a card to be drawn (it is up for 1.6 s)
START_S = 10.0
POLL_S = 0.05
SINK = "@DEFAULT_AUDIO_SINK@"

type Send = Callable[[str], None]


@dataclass(frozen=True)
class Step:
    """A state to set up and the action whose card is photographed."""

    name: str
    action: str
    lights: tuple[int, int] | None = None  # raw screen and keyboard levels
    volume: tuple[str, bool] | None = None  # wpctl volume and mute
    player: str | None = None  # "Playing"/"Paused": start the mock player; "gone": stop it


STEPS = (
    Step("brightness", "show-brightness", lights=(40, 256)),
    Step("brightness-up", "brightness-up"),
    Step("kbd-off", "show-kbd", lights=(40, 0)),
    Step("kbd-down", "kbd-down", lights=(40, 256)),
    Step("volume", "show-volume", volume=("0.40", False)),
    Step("volume-up", "volume-up"),
    Step("muted", "mute"),
    Step("volume-high", "show-volume", volume=("0.80", False)),
    Step("media-playing", "show-media", player="Playing"),
    Step("media-next", "media-next"),
    Step("media-paused", "media-play-pause"),
    Step("no-player", "show-media", player="gone"),
)


def scale_2x(session: Session) -> None:
    socket = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    subprocess.run([SWAYMSG, "-s", str(socket), SCALE_2X], check=True, capture_output=True)  # noqa: S603


@contextmanager
def pipewire(folder: Path) -> Iterator[dict[str, str]]:
    """The test's PipeWire with its socket in ``folder`` (a runtime folder); yields the environment that reaches it.

    The folder may be the session's runtime folder, or one of its own for a process that keeps the session's.
    """
    env = {"XDG_RUNTIME_DIR": str(folder), "PIPEWIRE_RUNTIME_DIR": str(folder)}
    daemon = subprocess.Popen(  # noqa: S603 - the system's pipewire with the test's config
        [PIPEWIRE, "-c", str(PIPEWIRE_CONFIG)],
        env=os.environ | env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + START_S
    while not (folder / "pipewire-0").exists():
        if time.monotonic() > deadline:
            daemon.kill()
            msg = "the test's PipeWire did not start"
            raise RuntimeError(msg)
        time.sleep(POLL_S)
    try:
        yield env
    finally:
        daemon.terminate()
        daemon.wait(timeout=START_S)


def light_root() -> Path:
    return Path(tempfile.mkdtemp(prefix="nd-lights-"))


def corner(session: Session) -> bytes:
    """A screenshot of the card's corner (PNG). Each one also asks headless Sway for a frame: it draws only then."""
    return subprocess.run(  # noqa: S603 - the test's own Sway
        [GRIM, "-g", CARD_REGION, "-"], env=session.env, capture_output=True, check=True
    ).stdout


def settled(session: Session, unlike: set[bytes]) -> bytes:
    """The corner once a new picture has stayed the same for two screenshots (nothing in ``unlike``).

    GTK draws a change on the frame after it is asked for one, and on a loaded machine later still: a picture is taken
    once it has stopped changing, so it shows the card as drawn, not a frame on the way.
    """
    deadline, last = time.monotonic() + START_S, b""
    while time.monotonic() < deadline:
        time.sleep(FRAME_S)
        shot = corner(session)
        if shot == last and shot not in unlike:
            return shot
        last = shot
    msg = "the card was not drawn"
    raise TimeoutError(msg)


def gone(session: Session, empty: bytes) -> None:
    """Wait until the card has gone (the corner is ``empty`` again).

    Every step starts from a hidden card: one updated while it is still up keeps the size it had (GTK does not shrink
    a window on screen), so a card's size would otherwise depend on how quickly the action came.
    """
    deadline = time.monotonic() + START_S
    while corner(session) != empty:
        if time.monotonic() > deadline:
            msg = "the card did not go"
            raise TimeoutError(msg)
        time.sleep(FRAME_S)


def capture(session: Session, sound_env: dict[str, str], root: Path, send: Send, out: Path) -> list[Path]:
    """Photograph every step's card into ``out``; ``send`` delivers one action and returns once it is handled."""
    out.mkdir(parents=True, exist_ok=True)
    empty = corner(session)
    seen = {empty}  # a new step's picture is none of these
    player: subprocess.Popen[bytes] | None = None
    shots = []
    try:
        for step in STEPS:
            if step.lights is not None:
                osd_services.light_tree(root, *step.lights)
            if step.volume is not None:
                volume, muted = step.volume
                for args in (["set-volume", SINK, volume], ["set-mute", SINK, "1" if muted else "0"]):
                    subprocess.run([WPCTL, *args], env=os.environ | sound_env, check=True, timeout=START_S)  # noqa: S603
            if step.player == "gone" and player is not None:
                player.terminate()
                player.wait()
                player = None
            elif step.player is not None:
                player = osd_services.start_player(step.player)
            send(step.action)
            picture = settled(session, seen)
            seen.add(picture)
            shot = out / f"{step.name}.png"
            shot.write_bytes(picture)
            shots.append(shot)
            gone(session, empty)
    finally:
        if player is not None:
            player.terminate()
            player.wait()
    return shots
