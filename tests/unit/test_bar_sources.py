"""The bar's sources read what Waybar's modules read, and follow changes without polling where there is a signal."""

import datetime as dt
import json
import socket
import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest
from gi.repository import GLib

from neodesk.bar import sources, text

WAIT_S = 3.0


def spin(until: Callable[[], object], wait_s: float = WAIT_S) -> bool:
    """Run the main loop until ``until()`` is true (False after ``wait_s``)."""
    deadline = time.monotonic() + wait_s
    context = GLib.MainContext.default()
    while time.monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        if until():
            return True
        time.sleep(0.01)
    return False


WORKSPACES = [
    {"id": 2, "name": "2", "monitor": "eDP-1"},
    {"id": 1, "name": "1", "monitor": "eDP-1"},
    {"id": 3, "name": "3", "monitor": "HDMI-A-1"},
    {"id": -98, "name": "special:scratch", "monitor": "eDP-1"},
]
MONITORS = [
    {"name": "eDP-1", "activeWorkspace": {"id": 2}},
    {"name": "HDMI-A-1", "activeWorkspace": {"id": 3}},
]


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


@pytest.fixture
def hyprland(socket_dir: Path) -> Iterator[FakeHyprland]:
    fake = FakeHyprland(socket_dir, {"j/workspaces": json.dumps(WORKSPACES), "j/monitors": json.dumps(MONITORS)})
    yield fake
    fake.close()


def test_workspaces_per_monitor_in_number_order_without_special_ones(hyprland: FakeHyprland) -> None:
    found = sources.Hyprland(hyprland.folder).workspaces()
    assert [w.name for w in found.on("eDP-1")] == ["1", "2"]
    assert [w.name for w in found.on("HDMI-A-1")] == ["3"]
    assert found.active == {"eDP-1": 2, "HDMI-A-1": 3}
    assert not any(w.name.startswith("special:") for w in found.all)


def test_switching_asks_hyprland_to_focus_the_workspace(hyprland: FakeHyprland) -> None:
    sources.Hyprland(hyprland.folder).switch_to(4)
    assert hyprland.requests == ["dispatch hl.dsp.focus({ workspace = 4 })"]


def test_workspace_events_are_coalesced_and_others_ignored(hyprland: FakeHyprland) -> None:
    calls: list[int] = []
    raw: list[tuple[str, str]] = []
    hypr = sources.Hyprland(hyprland.folder)
    hypr.watch(lambda: calls.append(1))
    hypr.listen(lambda event, data: raw.append((event, data)))
    assert spin(lambda: hyprland.listeners)
    hyprland.send("workspacev2>>3,3")
    hyprland.send("focusedmon>>HDMI-A-1,3")
    assert spin(lambda: len(raw) == 2)
    assert spin(lambda: calls)
    assert calls == [1]  # two events, one refresh
    hyprland.send("activewindowv2>>abc")
    assert spin(lambda: len(raw) == 3)
    spin(lambda: False, 0.1)
    assert calls == [1]
    assert raw[0] == ("workspacev2", "3,3")
    assert len(hyprland.listeners) == 1  # one event connection however many listeners


def test_no_event_socket_is_not_fatal(socket_dir: Path) -> None:
    hypr = sources.Hyprland(socket_dir)
    hypr.watch(lambda: None)  # logs and carries on


def test_hyprland_dir() -> None:
    env = {"XDG_RUNTIME_DIR": "/run/user/1000", "HYPRLAND_INSTANCE_SIGNATURE": "abc"}
    assert sources.hyprland_dir(env) == Path("/run/user/1000/hypr/abc")
    assert sources.hyprland_dir({"XDG_RUNTIME_DIR": "/run/user/1000"}) is None


def test_minutes_are_aligned_to_the_clock(monkeypatch: pytest.MonkeyPatch) -> None:
    waits: list[int] = []
    monkeypatch.setattr(GLib, "timeout_add", lambda ms, _fn: waits.append(ms))
    sources.watch_minutes(lambda: None, lambda: dt.datetime(2026, 11, 20, 9, 14, 45, 500_000, tzinfo=dt.UTC))
    assert waits == [14_500]


def test_minute_tick_calls_back_and_reschedules(monkeypatch: pytest.MonkeyPatch) -> None:
    ticks: list[Callable[[], bool]] = []
    calls: list[int] = []
    monkeypatch.setattr(GLib, "timeout_add", lambda _ms, fn: ticks.append(fn))
    sources.watch_minutes(lambda: calls.append(1), lambda: dt.datetime(2026, 11, 20, 9, 14, 0, tzinfo=dt.UTC))
    assert ticks[0]() is False
    assert calls == [1]
    assert len(ticks) == 2


def write_battery(supply: Path, name: str, capacity: str, status: str) -> None:
    folder = supply / name
    folder.mkdir(parents=True)
    (folder / "capacity").write_text(f"{capacity}\n", encoding="utf-8")
    (folder / "status").write_text(f"{status}\n", encoding="utf-8")


def test_battery_reads_the_first_battery(tmp_path: Path) -> None:
    write_battery(tmp_path, "BAT0", "82", "Discharging")
    write_battery(tmp_path, "BAT1", "10", "Charging")
    (tmp_path / "AC").mkdir()
    assert sources.battery(tmp_path) == text.BatteryState(82, text.Power.DISCHARGING)


def test_battery_skips_unreadable_ones_and_unknown_states(tmp_path: Path) -> None:
    write_battery(tmp_path, "BAT0", "n/a", "Full")
    write_battery(tmp_path, "BAT1", "55", "Weird")
    assert sources.battery(tmp_path) == text.BatteryState(55, text.Power.UNKNOWN)
    assert sources.battery(tmp_path / "none") is None


def test_battery_refreshes_every_minute_without_upower(monkeypatch: pytest.MonkeyPatch) -> None:
    timers: list[Callable[[], bool]] = []
    calls: list[int] = []
    monkeypatch.setattr(GLib, "timeout_add_seconds", lambda _s, fn: timers.append(fn))
    sources.watch_battery(lambda: calls.append(1), None)
    assert timers[0]() is True
    assert spin(lambda: calls)


@pytest.mark.parametrize(
    ("volume", "mute", "state"),
    [
        (
            "Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: 26214 /  40% / -23.88 dB",
            "Mute: no",
            text.VolumeState(40, muted=False),
        ),
        ("Volume: mono: 65536 / 100% / 0.00 dB", "Mute: yes", text.VolumeState(100, muted=True)),
        ("", "", None),
    ],
)
def test_parse_volume(volume: str, mute: str, state: text.VolumeState | None) -> None:
    assert sources.parse_volume(volume, mute) == state


def test_volume_asks_pactl_and_follows_its_events(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    fake = tmp_path / "bin"
    fake.mkdir()
    pactl = fake / "pactl"
    pactl.write_text(
        "#!/bin/sh\n"
        'case "$1" in\n'
        "  get-sink-volume) echo 'Volume: front-left: 26214 /  40% / -23.88 dB' ;;\n"
        "  get-sink-mute) echo 'Mute: no' ;;\n"
        "  subscribe) echo \"Event 'change' on sink #56\"; sleep 30 ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    pactl.chmod(0o755)
    monkeypatch.setenv("PATH", f"{fake}:{__import__('os').environ['PATH']}")
    changes: list[text.VolumeState | None] = []
    volume = sources.Volume(lambda: changes.append(volume.state))
    assert spin(lambda: len(changes) >= 2)  # the first read, then the read after the sink event
    assert changes[-1] == text.VolumeState(40, muted=False)
    if volume.subscription is not None:
        volume.subscription.force_exit()


def test_coalesce_runs_once_per_burst() -> None:
    calls: list[int] = []
    coalesce = sources.Coalesce(lambda: calls.append(1))
    coalesce.poke()
    coalesce.poke("ignored", 1)
    assert spin(lambda: calls)
    spin(lambda: False, 0.05)
    assert calls == [1]
    coalesce.poke()
    assert spin(lambda: len(calls) == 2)
