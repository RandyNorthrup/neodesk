"""AC-A11Y-1 for the UI kit: every interactive element has a role and an accessible name."""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from neodesk import paths
from tests import sandbox
from tests.ui.harness import headless_sway

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
PROBE_TIMEOUT_S = 60
NO_BUS = "unix:path=/nonexistent/neodesk-test-system-bus"  # the host must not reach this computer's services


def accessible_tree(
    script: Path, tmp_path: Path, args: list[str] | None = None, extra: dict[str, str] | None = None
) -> list[dict[str, object]]:
    dbus = shutil.which("dbus-run-session")
    assert dbus, "dbus-run-session (dbus) is needed for the accessibility bus"
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own probe script
            [
                dbus,
                f"--config-file={sandbox.bus_config()}",
                "--",
                sys.executable,
                str(HERE / "atspi_probe.py"),
                str(script),
                *(args or []),
            ],
            env=session.env | (extra or {}),
            capture_output=True,
            text=True,
            timeout=PROBE_TIMEOUT_S,
            check=False,
        )
    nodes = [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]
    assert nodes, f"no accessibility tree: {proc.stderr[-2000:]}"
    assert "error" not in nodes[0], nodes[0]
    return nodes


def unreachable(nodes: list[dict[str, object]]) -> list[dict[str, object]]:
    """Interactive elements on screen without a name, or that the keyboard cannot reach (AC-A11Y-1)."""
    shown = [n for n in nodes if n["interactive"] and n["showing"] and n["sensitive"]]
    # A GTK drop-down takes the keyboard on its own button, which is not in the tree: Tab still reaches it.
    return [n for n in shown if not n["name"] or (not n["focusable"] and n["role"] != "combo box")]


def test_every_interactive_kit_element_is_named(tmp_path: Path) -> None:
    nodes = accessible_tree(HERE / "kit_demo.py", tmp_path)
    interactive = [n for n in nodes if n["interactive"]]
    assert len(interactive) >= 6, interactive  # 2 chips, 2 tiles, the star, menu items
    unnamed = [n for n in interactive if not n["name"]]
    assert unnamed == []
    names = {n["name"] for n in interactive}
    assert {"All", "Internet", "Files", "Browser", "Show favorites"} <= names
    assert any(n["name"] == "Kit demo" for n in nodes), "the overlay window is named"
    assert any(n["name"] == "NeoDesk dock" for n in nodes), "the orb is named"


def run_script(script: Path, tmp_path: Path) -> list[str]:
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(script)],
            env=session.env,
            capture_output=True,
            text=True,
            timeout=PROBE_TIMEOUT_S,
            check=False,
        )
    assert proc.returncode == 0, proc.stderr[-2000:]
    return proc.stdout.splitlines()


def test_overlay_closes_on_escape_and_outside_clicks_and_flip_respects_reduced_motion(tmp_path: Path) -> None:
    results = run_script(HERE / "kit_behaviour.py", tmp_path)
    assert results == [
        "escape closes: True",
        "click inside keeps open: True",
        "click outside closes: True",
        "on_closed called: 2",
        "reduced-motion flip is instant: True",
        "animated flip returns to the front, second flip ignored: True",
        "toggle opens then closes: True",
        "stylesheet switches theme: sand",
        "orb awake in new theme: True forest-green",
        "system reduced motion is a bool: True",
    ]


def test_a_theme_reaches_every_surface_from_settings_or_the_file(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}", "DBUS_SYSTEM_BUS_ADDRESS": NO_BUS}
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "surfaces_theme.py")],
            env=session.env | env,
            capture_output=True,
            text=True,
            timeout=PROBE_TIMEOUT_S,
            check=False,
        )
    assert proc.stdout.splitlines() == [
        "the Animations setting reaches the running dock: True",
        "a theme chosen in Settings reaches every surface: True",
        "and so does one written into the file: True",
    ], proc.stderr[-3000:]
