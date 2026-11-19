"""Runs agent_scenario.py against mocked NetworkManager and BlueZ that libnm accepts as the real daemons.

libnm only registers its secret agent with a NetworkManager whose bus name is owned by root. Unless the tests
already run as root (CI containers), this harness runs inside an unprivileged user namespace (``unshare --user
--map-root-user``), where the private system bus, the mocks and the scenario all appear as uid 0, so nothing in
libnm's check is bypassed or weakened. The session bus
and gnome-keyring stay outside the namespace (the keyring refuses to run as root). argv[1] is a scratch home.
"""

import os
import subprocess
import sys
from pathlib import Path

from dbusmock import DBusTestCase

HERE = Path(__file__).parent
SCENARIO_TIMEOUT_S = 90


def main() -> int:
    DBusTestCase.start_system_bus()
    servers = [
        DBusTestCase.spawn_server_template(name, {}, stdout=subprocess.DEVNULL)[0]
        for name in ("networkmanager", "bluez5")
    ]
    try:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own scenario
            [sys.executable, str(HERE / "agent_scenario.py"), sys.argv[1]],
            env=dict(os.environ),
            capture_output=True,
            text=True,
            timeout=SCENARIO_TIMEOUT_S,
            check=False,
        )
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()
    sys.stdout.write(proc.stdout)
    sys.stderr.write(proc.stderr)
    return proc.returncode


sys.exit(main())
