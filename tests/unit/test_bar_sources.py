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


def write_supply(supply: Path, name: str, attributes: dict[str, object]) -> Path:
    """A power supply folder as the kernel lists it (a battery needs ``uevent``, as Waybar checks)."""
    folder = supply / name
    folder.mkdir(parents=True)
    for attribute, value in attributes.items():
        (folder / attribute).write_text(f"{value}\n", encoding="utf-8")
    return folder


@pytest.fixture(autouse=True)
def _listed_by_name(monkeypatch: pytest.MonkeyPatch) -> None:
    """Power supplies listed by name (the order on disk depends on the filesystem here; it decides the charger)."""
    listed = sources.listed
    monkeypatch.setattr(sources, "listed", lambda folder: sorted(listed(folder), key=lambda path: path.name))


def macbook(supply: Path, status: str, current: int, online: int = 0, charge_now: int = 3_000_000) -> None:
    """The owner's MacBook: BAT0 reports charge (µAh), voltage and current; ADP1 says whether it is online."""
    write_supply(supply, "ADP1", {"type": "Mains", "online": online, "uevent": ""})
    write_supply(
        supply,
        "BAT0",
        {
            "type": "Battery",
            "status": status,
            "capacity": 1,  # the kernel's own figure is not what Waybar shows when charge is known
            "charge_now": charge_now,
            "charge_full": 4_381_000,
            "voltage_now": 12_000_000,
            "current_now": current,
            "uevent": "",
        },
    )


# Every expected state below is what Waybar 0.16.0 showed for the same files (headless Sway, fake power_supply):
# the item and its tooltip.
@pytest.mark.parametrize(
    ("reading", "shown", "tooltip"),
    [
        (("Discharging", 1_234_567, 3_000_000), "On battery 68%", "Empty in 2 h 25 min"),
        (("Charging", 1_234_567, 3_000_000), "Charging 68%", "Full in 1 h 7 min"),
        (("Discharging", 0, 3_000_000), "On battery 68%", "Discharging"),  # no current: no estimate
        (("Discharging", 200_000_000, 3_000_000), "On battery 68%", "Empty in "),  # under a minute: Waybar's blank
        (("Charging", 50_000, 4_379_000), "Plugged in 100%", "Full in 0 h 2 min"),  # 100 % while charging is full
        (("Full", 0, 4_373_000), "Plugged in 100%", "Full"),
    ],
)
def test_battery_reads_as_waybar(tmp_path: Path, reading: tuple[str, int, int], shown: str, tooltip: str) -> None:
    status, current, charge_now = reading
    macbook(tmp_path, status, current, charge_now=charge_now)
    state = sources.battery(tmp_path)
    assert text.battery(state) == shown
    assert text.battery_tooltip(state) == tooltip


def test_the_charger_is_the_last_supply_listed_with_online_or_status(tmp_path: Path) -> None:
    """Waybar's adapter is whatever comes last; on the owner's machine that is the battery, which has no online.

    So an online charger listed first is never asked, and "Not charging" or an unknown state is not taken for
    Plugged (as Waybar showed); listed last, it is.
    """
    macbook(tmp_path, "Not charging", 0, online=1)  # listed ADP1, BAT0, as on the MacBook
    assert sources.battery(tmp_path) == text.BatteryState(68, text.Power.NOT_CHARGING)
    charger = write_supply(tmp_path, "ZAC", {"type": "Mains", "online": 1, "uevent": ""})  # listed last
    assert sources.battery(tmp_path) == text.BatteryState(68, text.Power.PLUGGED)
    assert text.battery_tooltip(sources.battery(tmp_path)) == "Plugged"
    (charger / "online").write_text("0\n", encoding="utf-8")
    assert sources.battery(tmp_path) == text.BatteryState(68, text.Power.NOT_CHARGING)


@pytest.mark.parametrize(
    ("online", "charge_now", "power"),
    [(0, 3_000_000, text.Power.DISCHARGING), (1, 3_000_000, text.Power.PLUGGED), (0, 4_381_000, text.Power.FULL)],
)
def test_an_unknown_state_is_the_chargers(tmp_path: Path, online: int, charge_now: int, power: text.Power) -> None:
    write_supply(tmp_path, "BAT0", {"type": "Battery", "status": "Unknown", "charge_now": charge_now, "uevent": ""})
    (tmp_path / "BAT0" / "charge_full").write_text("4381000\n", encoding="utf-8")
    write_supply(tmp_path, "ZAC", {"type": "Mains", "online": online, "uevent": ""})
    state = sources.battery(tmp_path)
    assert state is not None
    assert state.power is power


def test_batteries_are_added_up(tmp_path: Path) -> None:
    """Two batteries: the average capacity, the "smallest" state, and the estimate from their energy and power."""
    write_supply(
        tmp_path,
        "BAT0",
        {
            "type": "Battery",
            "status": "Full",
            "capacity": 1,  # worked out from energy instead
            "energy_now": 50_000_000,
            "energy_full": 50_000_000,
            "power_now": 0,
            "uevent": "",
        },
    )
    write_supply(
        tmp_path,
        "BAT1",
        {
            "type": "Battery",
            "status": "Discharging",
            "capacity": 1,  # worked out from energy instead
            "energy_now": 25_000_000,
            "energy_full": 50_000_000,
            "power_now": -10_000_000,
            "uevent": "",
        },
    )
    assert sources.battery(tmp_path) == text.BatteryState(75, text.Power.DISCHARGING, 7.5)
    assert text.battery_tooltip(sources.battery(tmp_path)) == "Empty in 7 h 30 min"


def test_the_kernels_time_to_empty_comes_first(tmp_path: Path) -> None:
    write_supply(
        tmp_path,
        "BAT0",
        {
            "type": "Battery",
            "status": "Discharging",
            "capacity": 40,
            "time_to_empty_now": 5400,
            "energy_now": 1,
            "power_now": 1,
            "uevent": "",
        },
    )
    assert text.battery_tooltip(sources.battery(tmp_path)) == "Empty in 1 h 30 min"


def test_what_waybar_does_not_take_for_a_battery(tmp_path: Path) -> None:
    write_supply(tmp_path, "BAT0", {"type": "Battery", "status": "Full", "capacity": 90})  # no uevent
    write_supply(
        tmp_path,
        "hidpp_battery_0",
        {"type": "Battery", "status": "Discharging", "capacity": 5, "scope": "Device", "uevent": ""},
    )  # a mouse's battery
    write_supply(tmp_path, "AC", {"type": "Mains", "online": 1, "uevent": ""})
    assert sources.battery(tmp_path) is None
    assert sources.battery(tmp_path / "none") is None
    write_supply(tmp_path, "BAT1", {"type": "Battery", "status": "Weird", "capacity": 55, "uevent": ""})
    assert sources.battery(tmp_path) == text.BatteryState(55, text.Power.UNKNOWN)


def test_battery_refreshes_every_minute_without_upower(monkeypatch: pytest.MonkeyPatch) -> None:
    timers: list[Callable[[], bool]] = []
    calls: list[int] = []
    monkeypatch.setattr(GLib, "timeout_add_seconds", lambda _s, fn: timers.append(fn))
    sources.watch_battery(lambda: calls.append(1), None)
    assert timers[0]() is True
    assert spin(lambda: calls)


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
