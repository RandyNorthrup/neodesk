"""Keep awake is one state: the bar's power flyout and Settings' Power page show and change the same one.

Found on the owner's machine (2026-11-23): the bar's switch had kept the computer awake for 14 days while Settings'
showed "off". The bar held keep awake as the user unit keep-awake.service; Settings held a logind lock of its own,
which ended with the desktop process. Both now use one implementation (``neodesk.keep_awake``,
``neodesk_services::keep_awake``) whose single source of truth is the unit.

Outside-in, against each implementation: the bar and the desktop process run as their own processes in one session,
on one stand-in systemd user manager (``tests/systemd_user_template.py``, whose transient units start, stop and go
as systemd's do). The bar is driven with the pointer, Settings through its accessibility tree; what each shows is
read from its tree, and what reached systemd from the stand-in.
"""

import json
import os
import subprocess
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import dbus
import pytest
from dbusmock import DBusTestCase

from neodesk import ipc, keep_awake
from neodesk.bar import sources, text
from tests import systemd_user_template
from tests.ui.bar_drive import IMPLEMENTATIONS, Drive, running_bar, wait
from tests.ui.shell_driver import BINARY, PYTHON_HOST
from tests.ui.test_bar_flyouts_outside_in import click_row, reopen
from tests.ui.test_bar_outside_in import flyout_box, marked

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

HERE = Path(__file__).parent
MOCK = "org.freedesktop.DBus.Mock"
MANAGER = "org.freedesktop.systemd1.Manager"
SETTINGS_WAIT_S = 30.0  # a ceiling against a hang: the desktop process starts and builds the page
REQUEST_S = 10.0
HOUR_S = 3600
# The desktop process draws the wallpaper: black, as the bar's tests read its flyouts off a black screen.
BLACK_WALLPAPER = '\n[wallpaper]\nmode = "colour"\ncolour = "#000000"\n'


@pytest.fixture
def systemd(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """The stand-in systemd user manager on a private session bus (no system bus: no battery service either)."""
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_session_bus()
    address = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    server = DBusTestCase.spawn_server_template(
        str(systemd_user_template.TEMPLATE), {}, stdout=subprocess.DEVNULL, system_bus=False
    )[0]
    try:
        yield {"DBUS_SESSION_BUS_ADDRESS": address}
    finally:
        server.terminate()
        server.wait()
        DBusTestCase.tearDownClass()


def manager(env: dict[str, str]) -> Any:  # noqa: ANN401 - dbus-python is untyped
    bus = dbus.bus.BusConnection(env["DBUS_SESSION_BUS_ADDRESS"])
    return bus.get_object(systemd_user_template.BUS_NAME, systemd_user_template.MAIN_OBJ)


def unit_runs(env: dict[str, str]) -> bool:
    """Whether keep-awake.service runs, as systemd says."""
    bus = dbus.bus.BusConnection(env["DBUS_SESSION_BUS_ADDRESS"])
    try:
        path = dbus.Interface(manager(env), MANAGER).GetUnit(keep_awake.KEEP_AWAKE_UNIT)
        unit = dbus.Interface(bus.get_object(systemd_user_template.BUS_NAME, path), "org.freedesktop.DBus.Properties")
        state = unit.Get(systemd_user_template.UNIT_IFACE, "ActiveState")
    except dbus.exceptions.DBusException:
        return False  # not loaded, or collected between the two calls: a stopped transient unit goes
    return str(state) == "active"


def started_with(env: dict[str, str]) -> list[list[str]]:
    """The inhibitor command line of every StartTransientUnit, in order."""
    calls = dbus.Interface(manager(env), MOCK).GetCalls()
    found = []
    for call in calls:
        if str(call[1]) == "StartTransientUnit":
            ((_path, argv, _ignore),) = dict(call[2][2])["ExecStart"]
            found.append([str(arg) for arg in argv[1:]])
    return found


class Desktop:
    """The desktop process in the bar's session: Settings opened by request, read and changed through its tree."""

    def __init__(self, drive: Drive, command: list[str], log: Path) -> None:
        """Start ``command`` with the bar's environment (its home, buses, display and accessibility bus)."""
        self.env = {k: v for k, v in drive.env.items() if k != "LD_PRELOAD"}
        self.socket = drive.session.runtime_dir / "neodesk-warm.sock"
        with log.open("a") as out:
            self.process = subprocess.Popen(command, env=drive.env, stdout=out, stderr=subprocess.STDOUT, text=True)  # noqa: S603

    def stop(self) -> None:
        """End the process (as systemd stops the unit), and wait for it."""
        if self.process.poll() is None:
            self.process.terminate()
            self.process.wait(timeout=REQUEST_S)

    def _atspi(self, *words: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "atspi_cli.py"), str(self.process.pid), *words],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=REQUEST_S * 3,
            check=False,
        )

    def switch(self) -> dict[str, Any] | None:
        """Settings' Keep awake switch, if it is on screen."""
        nodes = [json.loads(line) for line in self._atspi("dump").stdout.splitlines() if line.startswith("{")]
        return next((n for n in nodes if n["name"] == "Keep awake" and n["role"] == "switch" and n["showing"]), None)

    def keeping_awake(self) -> bool | None:
        """Whether the switch shows keep awake on (None: not on screen)."""
        found = self.switch()
        return None if found is None else bool(found["checked"])

    def open_power(self) -> None:
        """Settings on its Power page, once the switch is on screen."""

        def opened() -> bool:
            try:
                ipc.call(self.socket, ipc.Request("settings", {"page": "power"}), timeout=REQUEST_S)
            except OSError:
                return False  # not serving yet
            return wait(lambda: self.switch() is not None, REQUEST_S)

        assert wait(opened, SETTINGS_WAIT_S), "Settings opens on its Power page"

    def close(self) -> None:
        """Settings closed (its dimmed backdrop covers the bar while it is open)."""
        assert ipc.call(self.socket, ipc.Request("settings", {}), timeout=REQUEST_S) == {"open": False}
        assert wait(lambda: self.switch() is None, REQUEST_S), "Settings closed"

    def flip(self) -> None:
        """Flip the switch, as a click does."""
        assert self._atspi("act", "Keep awake", "switch").returncode == 0, "the switch can be flipped"


@contextmanager
def desktop(drive: Drive, command: list[str], log: Path) -> Iterator[Desktop]:
    started = Desktop(drive, command, log)
    try:
        yield started
    finally:
        started.stop()


def another_program_starts_it(env: dict[str, str]) -> None:
    """What a terminal or desktop-menus does: the unit started through systemd, not through NeoDesk."""
    properties = dbus.Array(
        [
            ("Description", dbus.String("Keep awake until turned off", variant_level=1)),
            (
                "ExecStart",
                dbus.Array(
                    [("/usr/bin/systemd-inhibit", ["systemd-inhibit", "sleep", "infinity"], False)],
                    signature="(sasb)",
                    variant_level=1,
                ),
            ),
        ],
        signature="(sv)",
    )
    aux = dbus.Array([], signature="(sa(sv))")
    dbus.Interface(manager(env), MANAGER).StartTransientUnit(keep_awake.KEEP_AWAKE_UNIT, "replace", properties, aux)


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_bar_and_settings_show_and_change_one_keep_awake(
    implementation: str, tmp_path: Path, systemd: dict[str, str]
) -> None:
    """Either surface shows and changes the one state; an open Settings page follows it at once; it outlives a restart.

    Settings' overlay dims the whole output, the bar included, so the bar is driven while Settings is closed.
    """
    battery = text.battery(sources.battery())
    if not battery:
        pytest.skip("the power flyout opens from the battery item, which shows only on a machine with a battery")
    item = battery.split()[0]
    command = [str(BINARY)] if implementation == "native" else PYTHON_HOST
    log = tmp_path / "desktop.log"
    with running_bar(implementation, tmp_path, config=BLACK_WALLPAPER, env=systemd) as drive:
        with desktop(drive, command, log) as first:
            first.open_power()
            assert first.keeping_awake() is False, "off: no unit runs"

            # Started or stopped by another program while the page is open: the switch follows at once.
            another_program_starts_it(systemd)
            assert wait(lambda: first.keeping_awake() is True), "an open page follows the unit"
            dbus.Interface(manager(systemd), MANAGER).StopUnit(keep_awake.KEEP_AWAKE_UNIT, "replace")
            assert wait(lambda: first.keeping_awake() is False), "and follows it going"
            first.close()

            # The bar turns it on for an hour: Settings shows it.
            reopen(drive, item)
            click_row(drive, "For 1 hour")
            assert wait(lambda: unit_runs(systemd)), "the bar started the unit"
            argv = started_with(systemd)[-1]
            assert argv[:2] == ["--what=idle:sleep", "--who=Keep awake"]
            assert argv[2].startswith("--why=Keep awake until ")
            assert argv[3:5] == ["--mode=block", "sleep"]
            assert HOUR_S - 60 <= int(argv[5]) <= HOUR_S, "until an hour from now"
            if flyout_box(drive) is not None:
                drive.keys("Escape")
            first.open_power()
            assert wait(lambda: first.keeping_awake() is True), "Settings shows the bar's keep awake"

            # Settings turns it off: the unit goes, and the bar's flyout shows it off.
            first.flip()
            assert wait(lambda: not unit_runs(systemd)), "Settings stopped the unit"
            assert wait(lambda: first.keeping_awake() is False), "the switch stays where it was put"
            first.close()
            reopen(drive, item)
            assert wait(lambda: marked(drive, "Off")), "the bar shows Settings' change"
            drive.keys("Escape")

            # Settings turns it on: until turned off, with the bar's lid choice (off); the bar shows it.
            first.open_power()
            first.flip()
            assert wait(lambda: unit_runs(systemd)), "Settings started the unit"
            assert wait(lambda: first.keeping_awake() is True)
            argv = started_with(systemd)[-1]
            assert (argv[0], argv[-2:]) == ("--what=idle:sleep", ["sleep", "infinity"])
            first.close()
            reopen(drive, item)
            assert wait(lambda: marked(drive, "Until I turn it off")), "the bar shows Settings' keep awake"

            # The bar's lid option still applies at once; Settings still shows keep awake on.
            click_row(drive, "Also with the lid closed")
            assert wait(lambda: started_with(systemd)[-1][0] == "--what=idle:sleep:handle-lid-switch")
            assert wait(lambda: unit_runs(systemd))
            if flyout_box(drive) is not None:
                drive.keys("Escape")
            first.open_power()
            assert wait(lambda: first.keeping_awake() is True)

        # The desktop process restarts: keep awake outlives it, as the unit does, and Settings shows it again.
        assert unit_runs(systemd), "the unit outlives the desktop process"
        with desktop(drive, command, log) as second:
            second.open_power()
            assert wait(lambda: second.keeping_awake() is True), "Settings shows it after a restart"
            second.close()
            reopen(drive, item)
            click_row(drive, "Off")
            assert wait(lambda: not unit_runs(systemd)), "the bar stopped the unit"
            if flyout_box(drive) is not None:
                drive.keys("Escape")
            second.open_power()
            assert wait(lambda: second.keeping_awake() is False), "Settings shows the bar's change"
