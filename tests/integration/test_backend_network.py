"""AC-NETWORK-1/2/3, AC-BLUETOOTH-1: backends and agents against mocked services on a private system bus."""

import os
import shutil
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

import pytest
from dbusmock import DBusTestCase

from tests import sandbox

pytestmark = pytest.mark.integration

HERE = Path(__file__).parent
ROOT = HERE.parents[1]
# The scenarios import tests.integration.*; the package must come from this checkout's src, not an installed copy.
PYTHONPATH = f"{ROOT / 'src'}:{ROOT}"


@pytest.fixture
def mock_system_bus(monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    """A private system bus with python-dbusmock's NetworkManager and BlueZ templates."""
    # dbusmock points DBUS_SYSTEM_BUS_ADDRESS at its bus and never puts it back; monkeypatch restores it.
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    servers = [
        DBusTestCase.spawn_server_template(name, {}, stdout=subprocess.DEVNULL)[0]
        for name in ("networkmanager", "bluez5")
    ]
    try:
        yield address
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


def run(script: str, address: str, *args: str) -> list[str]:
    env = dict(os.environ) | {"DBUS_SYSTEM_BUS_ADDRESS": address, "PYTHONPATH": PYTHONPATH}
    proc = subprocess.run(  # noqa: S603 - runs this checkout's own scenario script
        [sys.executable, str(HERE / script), *args],
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr[-3000:]
    failed = [line for line in proc.stdout.splitlines() if not line.endswith("True")]
    assert not failed, f"{failed}\n{proc.stderr[-3000:]}"  # the scenario's own diagnostics help here
    return proc.stdout.splitlines()


def test_network_backend(mock_system_bus: str, tmp_path: Path) -> None:
    lines = run("network_scenario.py", mock_system_bus, str(tmp_path))
    assert lines, "the scenario printed nothing"
    failed = [line for line in lines if not line.endswith("True")]
    assert failed == []
    assert len(lines) == 46


def test_bluetooth_backend_and_agent(mock_system_bus: str) -> None:
    lines = run("bluetooth_scenario.py", mock_system_bus)
    failed = [line for line in lines if not line.endswith("True")]
    assert failed == []
    assert len(lines) == 31


KEYRING_PASSWORD = "test"  # a throwaway keyring in a scratch home


def test_agents_keyring_and_live_refresh(tmp_path: Path, socket_dir: Path) -> None:
    """The password agent as NetworkManager drives it, with a real (private) gnome-keyring.

    agent_harness.py explains why the mocked services run in a user namespace.
    """
    keyring = shutil.which("gnome-keyring-daemon")
    assert keyring, "gnome-keyring is needed"
    # As root (CI containers) the mocks already run as uid 0; otherwise a user namespace maps them to it.
    unshare = shutil.which("unshare")
    assert unshare or os.geteuid() == 0, "util-linux unshare is needed when not running as root"
    as_root = "" if os.geteuid() == 0 else f"{unshare} --user --map-root-user "
    runtime = socket_dir / "run"
    runtime.mkdir(mode=0o700)
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(tmp_path),
        "XDG_RUNTIME_DIR": str(runtime),
        "XDG_DATA_HOME": str(tmp_path / "data"),
        "TMPDIR": str(socket_dir),
        "PYTHONPATH": PYTHONPATH,
    } | {k: v for k, v in os.environ.items() if k.startswith("COVERAGE")}
    script = (
        f"printf %s {KEYRING_PASSWORD} | {keyring} --unlock --components=secrets >/dev/null 2>&1 && "
        f'exec {as_root}"$0" {HERE / "agent_harness.py"} {tmp_path}'
    )
    proc = subprocess.run(  # noqa: S603 - dbus-run-session runs our interpreter and our own scripts
        [
            "/usr/bin/dbus-run-session",
            f"--config-file={sandbox.bus_config()}",
            "--",
            "sh",
            "-c",
            script,
            sys.executable,
        ],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=(tmp_path / "stderr.txt").open("w"),  # a file: the keyring daemon outlives the session briefly
        text=True,
        timeout=150,
        check=False,
    )
    stderr = (tmp_path / "stderr.txt").read_text(encoding="utf-8")
    assert proc.returncode == 0, stderr[-3000:]
    lines = proc.stdout.splitlines()
    assert [line for line in lines if not line.endswith("True")] == []
    assert len(lines) == 18


def test_bar_network_and_bluetooth_items(mock_system_bus: str) -> None:
    lines = run("bar_scenario.py", mock_system_bus)
    assert len(lines) == 11
