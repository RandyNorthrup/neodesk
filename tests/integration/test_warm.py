"""The warm host serves requests on its private socket inside a real (headless) Wayland session.

The warm host is the native desktop process now (``neodesk warm`` runs neodesk-shell): it answers the dock, launcher,
All applications, the key OSD, the power menu and the window switcher itself and hands Settings to its Python
helper.
Every request and reply here is the one the Python host gave.
"""

import os
import subprocess
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk import ipc, paths
from neodesk.osd.card import window as osd_window
from tests import cargo_target
from tests.ui.harness import Session, headless_sway

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = [pytest.mark.integration, pytest.mark.usefixtures("native_built")]

ROOT = Path(__file__).resolve().parents[2]
NATIVE_COMMAND = cargo_target.debug() / "neodesk"  # `neodesk warm` runs neodesk-shell, installed beside it

READY_TIMEOUT_S = 10.0
NO_SYSTEM_BUS = "unix:path=/nonexistent/neodesk-test-system-bus"
POLL_S = 0.05


# Every request here gets this budget: the tests are about what the host answers, not how fast (the timing budgets have
# their own tests). The first opening of a surface builds it, and on a loaded machine the host's start-up can hold a
# request up for a second or more (PLAN.md, Assessment).
UI_TIMEOUT_S = 10.0
CARD_SETTLE_S = 0.8


def timed(sock: Path, request: ipc.Request) -> ipc.JsonValue:
    return ipc.call(sock, request, timeout=UI_TIMEOUT_S)


@pytest.fixture
def warm_host(tmp_path: Path) -> Iterator[tuple[Session, Path]]:
    with headless_sway(tmp_path) as session:
        # No system bus: the host must not register agents with this computer's NetworkManager or BlueZ.
        env = session.env | {
            "HOME": str(tmp_path / "home"),
            "DBUS_SYSTEM_BUS_ADDRESS": NO_SYSTEM_BUS,
            "PYTHONPATH": str(ROOT / "src"),  # the helper (`python -m neodesk.handover`) runs from the working tree
        }
        log = (tmp_path / "warm.log").open("w")
        proc = subprocess.Popen([str(NATIVE_COMMAND), "warm"], env=env, stdout=log, stderr=subprocess.STDOUT)  # noqa: S603
        sock = session.runtime_dir / "neodesk-warm.sock"
        try:
            deadline = time.monotonic() + READY_TIMEOUT_S
            while not sock.exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    pytest.fail(f"warm host did not start: {(tmp_path / 'warm.log').read_text()}")
                time.sleep(POLL_S)
            yield session, sock
        finally:
            proc.terminate()
            proc.wait(timeout=READY_TIMEOUT_S)
            log.close()
        assert not sock.exists(), "the host must remove its socket on exit"


def test_ping_answers_with_the_host_pid(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    result = timed(sock, ipc.Request("ping"))
    assert isinstance(result, dict)
    assert isinstance(result["pid"], int)
    assert result["pid"] != os.getpid()


def test_the_native_desktop_process_answers(warm_host: tuple[Session, Path]) -> None:
    """`neodesk warm` runs the native desktop process (its Python part runs beside it, handed requests over)."""
    _session, sock = warm_host
    result = timed(sock, ipc.Request("ping"))
    assert isinstance(result, dict)
    exe = Path(f"/proc/{result['pid']}/exe").resolve().name
    assert exe == "neodesk-shell", f"the desktop process runs as {exe}"


def test_unknown_commands_and_malformed_requests_are_rejected(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    with pytest.raises(ipc.RemoteError, match="unknown command 'nope'"):
        timed(sock, ipc.Request("nope"))
    import socket  # noqa: PLC0415

    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as raw:
        raw.connect(str(sock))
        raw.sendall(ipc.encode({"v": 99, "cmd": "ping"}))
        reply = ipc.receive(raw)
    assert reply == {"ok": False, "error": "unsupported protocol version 99"}


def test_theme_requests_restyle_or_are_rejected(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    assert timed(sock, ipc.Request("theme", {"theme": "slate"})) == {"theme": "slate"}
    with pytest.raises(ipc.RemoteError, match="unknown theme 'pink'"):
        timed(sock, ipc.Request("theme", {"theme": "pink"}))
    with pytest.raises(ipc.RemoteError, match="expected a theme name"):
        timed(sock, ipc.Request("theme", {"theme": 3}))


def test_launcher_command_toggles_through_the_host(warm_host: tuple[Session, Path], tmp_path: Path) -> None:
    session, _sock = warm_host
    env = session.env | {"HOME": str(tmp_path / "home")}
    first = subprocess.run(
        [sys.executable, "-m", "neodesk", "launcher", "calc"],
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
        check=False,
    )
    assert first.returncode == 0, first.stderr
    second = subprocess.run(
        [sys.executable, "-m", "neodesk", "launcher"], env=env, capture_output=True, text=True, timeout=20, check=False
    )
    assert second.returncode == 0, second.stderr
    sock = session.runtime_dir / "neodesk-warm.sock"
    assert timed(sock, ipc.Request("launcher", {})) == {"open": True}, "two toggles closed it; a third opens"


def test_power_menu_command_toggles_through_the_host(warm_host: tuple[Session, Path], tmp_path: Path) -> None:
    """The power key runs ``neodesk power-menu``: it opens the menu, and pressing it again closes it."""
    session, sock = warm_host
    env = session.env | {"HOME": str(tmp_path / "home")}
    for _press in range(2):
        proc = subprocess.run(
            [sys.executable, "-m", "neodesk", "power-menu"],
            env=env,
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
        assert proc.returncode == 0, proc.stderr
    assert timed(sock, ipc.Request("power-menu")) == {"open": True}, "two presses closed it; a third opens"
    assert timed(sock, ipc.Request("power-menu")) == {"open": False}


def test_launcher_without_host_reports_not_running(tmp_path: Path) -> None:
    runtime = tmp_path / "r"
    runtime.mkdir()
    env = dict(os.environ) | {"HOME": str(tmp_path / "home"), "XDG_RUNTIME_DIR": str(runtime)}
    proc = subprocess.run(
        [sys.executable, "-m", "neodesk", "launcher"], env=env, capture_output=True, text=True, timeout=20, check=False
    )
    assert proc.returncode == 3
    assert "not running" in proc.stderr


def test_launcher_print_lists_sections(tmp_path: Path) -> None:
    runtime = tmp_path / "r"
    runtime.mkdir()
    env = dict(os.environ) | {"HOME": str(tmp_path / "home"), "XDG_RUNTIME_DIR": str(runtime)}
    (tmp_path / "home").mkdir()
    proc = subprocess.run(
        [sys.executable, "-m", "neodesk", "launcher", "--print", "2*21"],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr
    assert proc.stdout.splitlines()[:2] == ["CALCULATOR", "   " + f"{'42':<40} {'Calculator':<20} 2*21 ="]


def test_surface_requests(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    assert timed(sock, ipc.Request("dock", {"action": "wake"})) == {"open": False}
    assert timed(sock, ipc.Request("dock", {"action": "toggle"})) == {"open": True}
    assert timed(sock, ipc.Request("dock", {"action": "toggle"})) == {"open": False}
    with pytest.raises(ipc.RemoteError, match="unknown action 'fly'"):
        timed(sock, ipc.Request("dock", {"action": "fly"}))
    assert timed(sock, ipc.Request("all-apps")) == {"open": True}
    assert timed(sock, ipc.Request("all-apps")) == {"open": False}
    assert timed(sock, ipc.Request("settings", {"page": "about"})) == {"open": True}
    assert timed(sock, ipc.Request("settings", {"page": "dock"})) == {"open": True}, "another page stays open"
    assert timed(sock, ipc.Request("settings", {})) == {"open": False}
    with pytest.raises(ipc.RemoteError, match="no Settings page 'games'"):
        timed(sock, ipc.Request("settings", {"page": "games"}))


def test_the_host_shows_the_key_osd(warm_host: tuple[Session, Path]) -> None:
    """The warm host owns the key OSD: its requests reach it (no PipeWire or player here: the card says so)."""
    _session, sock = warm_host
    assert timed(sock, ipc.Request("osd", {"action": "show-volume"})) == {"card": "volume"}
    assert timed(sock, ipc.Request("osd", {"action": "media-next"})) == {"card": "media"}
    with pytest.raises(ipc.RemoteError, match="unknown action 'eject'"):
        timed(sock, ipc.Request("osd", {"action": "eject"}))
    with pytest.raises(ipc.RemoteError, match="unknown action None"):
        timed(sock, ipc.Request("osd", {}))


def test_switcher_requests_toggle_and_reject_bad_arguments(warm_host: tuple[Session, Path]) -> None:
    _session, sock = warm_host
    # Outside Hyprland the windows cannot be listed: it still opens (saying so) and the key closes it.
    assert timed(sock, ipc.Request("switcher", {"view": ""})) == {"open": True}
    assert timed(sock, ipc.Request("switcher", {"view": ""})) == {"open": False}
    assert timed(sock, ipc.Request("switcher", {"view": "list", "preview": 5})) == {"open": True}
    assert timed(sock, ipc.Request("switcher", {"preview": 5})) == {"open": True}, "a preview replaces a preview"
    assert timed(sock, ipc.Request("switcher", {})) == {"open": False}
    with pytest.raises(ipc.RemoteError, match="unknown view 'wall'"):
        timed(sock, ipc.Request("switcher", {"view": "wall"}))
    for preview in (0, -1, True, "2"):
        with pytest.raises(ipc.RemoteError, match="preview must be a number of seconds above 0"):
            timed(sock, ipc.Request("switcher", {"preview": preview}))


CARD = f"{1280 - osd_window.MARGIN - osd_window.WIDTH // 2},{osd_window.MARGIN + 6} 1x1"  # the OSD card's glass


def card_glass(session: Session, sock: Path) -> bytes:
    """Show the volume card and read one pixel of its glass."""
    timed(sock, ipc.Request("osd", {"action": "show-volume"}))
    time.sleep(CARD_SETTLE_S)  # the card is drawn on the next frame
    env = {k: v for k, v in session.env.items() if k != "LD_PRELOAD"}
    shot = subprocess.run(["/usr/bin/grim", "-t", "ppm", "-g", CARD, "-"], env=env, capture_output=True, check=True)  # noqa: S603
    return shot.stdout[-3:]


def test_a_theme_change_recolours_the_hosts_recreated_surfaces(warm_host: tuple[Session, Path]) -> None:
    """The key OSD card (like the switcher, power menu and viewer, written in Rose Gold) follows the theme."""
    session, sock = warm_host

    def glass() -> bytes:
        return card_glass(session, sock)

    rose = glass()
    assert timed(sock, ipc.Request("theme", {"theme": "slate"})) == {"theme": "slate"}
    slate = glass()
    assert rose != slate, f"the card kept its colour: {rose!r}"


def test_a_config_file_edited_by_hand_reaches_the_running_host(warm_host: tuple[Session, Path], tmp_path: Path) -> None:
    """The host follows config.toml as the bar does: no restart for a hand edit (or another program's save)."""
    session, sock = warm_host
    path = paths.resolve(session.env | {"HOME": str(tmp_path / "home")}).config_file
    rose = card_glass(session, sock)
    path.write_text(
        path.read_text(encoding="utf-8").replace('theme = "rose-gold"', 'theme = "slate"'), encoding="utf-8"
    )
    deadline = time.monotonic() + READY_TIMEOUT_S
    while card_glass(session, sock) == rose and time.monotonic() < deadline:
        pass
    assert card_glass(session, sock) != rose, "the host kept the theme the file no longer names"
    path.write_text("[appearance]\ntheme = 3\n", encoding="utf-8")  # a broken file is ignored: the host keeps going
    time.sleep(CARD_SETTLE_S)
    assert timed(sock, ipc.Request("ping")) is not None


def latency_figures(sock: Path) -> dict[str, dict[str, float]]:
    """The host's key-to-screen figures per surface (`neodesk stats`)."""
    answer = timed(sock, ipc.Request("stats"))
    assert isinstance(answer, dict)
    figures = answer["latency"]
    assert isinstance(figures, dict)
    return {kind: {k: float(v) for k, v in values.items()} for kind, values in figures.items()}  # type: ignore[union-attr,arg-type]


def test_key_to_screen_latency_is_measured(warm_host: tuple[Session, Path]) -> None:
    """A surface request carrying its command's start is timed to the first frame; `stats` reports it."""
    _session, sock = warm_host
    assert latency_figures(sock) == {}
    started = time.clock_gettime(time.CLOCK_BOOTTIME)  # the key press: now (the test process may be minutes old)
    assert timed(sock, ipc.Request("launcher", {"query": "", "started": started})) == {"open": True}
    deadline = time.monotonic() + UI_TIMEOUT_S
    while not latency_figures(sock) and time.monotonic() < deadline:
        time.sleep(POLL_S)
    figures = latency_figures(sock)
    assert figures["launcher"]["count"] == 1
    assert 0 < figures["launcher"]["median_ms"] < 60_000
    assert timed(sock, ipc.Request("launcher", {"started": started})) == {"open": False}
    assert latency_figures(sock)["launcher"]["count"] == 1, "closing is not timed"
