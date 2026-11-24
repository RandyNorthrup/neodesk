"""AC-POWER-1/2, AC-LOCK-1 (fingerprints), AC-TIME-1/2: backends against mocked system services."""

import os
import subprocess
from collections.abc import Iterator
from pathlib import Path

import pytest
from dbusmock import DBusTestCase

from tests.integration.test_backend_network import run

pytestmark = pytest.mark.integration

TEMPLATES = ("upower", "upower_power_profiles_daemon", "logind", "timedated")


@pytest.fixture
def power_bus(monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    """A private system bus with UPower, power-profiles-daemon and logind mocks, and an empty fprintd."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    servers = [DBusTestCase.spawn_server_template(name, {}, stdout=subprocess.DEVNULL)[0] for name in TEMPLATES]
    servers.append(
        DBusTestCase.spawn_server(
            "net.reactivated.Fprint",
            "/net/reactivated/Fprint/Manager",
            "net.reactivated.Fprint.Manager",
            system_bus=True,
            stdout=subprocess.DEVNULL,
        )
    )
    try:
        yield address
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


def test_power_fingerprints_and_time(power_bus: str, tmp_path: Path) -> None:
    lines = run("power_scenario.py", power_bus, str(tmp_path))
    assert [line for line in lines if not line.endswith("True")] == []
    assert len(lines) == 34
