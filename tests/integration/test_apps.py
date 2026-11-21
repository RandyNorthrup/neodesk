"""AC-APPS-2/3, AC-DEF-1/2: overrides and default apps (and the Default apps page) with GIO, checked by `gio mime`."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.integration

HERE = Path(__file__).parent
ROOT = HERE.parents[1]
FIXTURE = ROOT / "tests" / "fixtures" / "mime-apps"


def test_default_apps_and_overrides(tmp_path: Path) -> None:
    system = tmp_path / "system"
    shutil.copytree(FIXTURE, system)
    (system / "mime").symlink_to("/usr/share/mime")  # file types from the system; apps only from the fixture
    tool = shutil.which("update-desktop-database")
    assert tool, "desktop-file-utils is needed"
    # GIO finds apps for a file type through mimeinfo.cache, which packages build with this tool.
    subprocess.run([tool, str(system / "applications")], check=True)  # noqa: S603 - a fixed tool and our folder
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(tmp_path / "home"),
        "XDG_CONFIG_HOME": str(tmp_path / "config"),
        "XDG_DATA_HOME": str(tmp_path / "data"),
        "XDG_DATA_DIRS": str(system),
        "XDG_STATE_HOME": str(tmp_path / "state"),
        "XDG_CACHE_HOME": str(tmp_path / "cache"),
        "GSETTINGS_SCHEMA_DIR": "/usr/share/glib-2.0/schemas",
        "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}",
        "GIO_USE_VFS": "local",
    } | {k: v for k, v in os.environ.items() if k.startswith("COVERAGE")}
    proc = subprocess.run(  # noqa: S603 - our interpreter and our own scenario
        [sys.executable, str(HERE / "apps_scenario.py")],
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr[-3000:]
    lines = proc.stdout.splitlines()
    failed = [line for line in lines if not line.endswith("True")]
    assert not failed, "\n".join(failed)
    assert len(lines) == 38
