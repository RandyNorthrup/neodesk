# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in Wayland UI tests for the native Workspace Overview (`neodesk overview`)."""

import json
from pathlib import Path

import pytest

from tests.ui.fake_hyprland import SIGNATURE, FakeHyprland
from tests.ui.harness import Session
from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.test_shell_dock import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

MONITOR = {
    "name": "HEADLESS-1",
    "description": "",
    "width": 1280,
    "height": 800,
    "refreshRate": 60.0,
    "x": 0,
    "y": 0,
    "scale": 1.0,
    "transform": 0,
    "focused": True,
    "disabled": False,
    "availableModes": [],
}

WINDOWS = [
    ("0x10", "", "kitty", "kitty", "Build terminal", "1"),
    ("0x20", "", "google-chrome", "google-chrome", "NeoDesk Docs", "2"),
    ("0x30", "", "org.neodesk.Scratch", "org.neodesk.Scratch", "Hidden overlay", "special:scratch"),
]


def _clients() -> bytes:
    return json.dumps(
        [
            {
                "address": addr,
                "stableId": sid,
                "class": cls,
                "initialClass": initial,
                "title": title,
                "workspace": {"id": idx + 1, "name": ws},
                "mapped": True,
                "focusHistoryID": idx,
            }
            for idx, (addr, sid, cls, initial, title, ws) in enumerate(WINDOWS)
        ]
    ).encode()


def test_workspace_overview_groups_workspaces_switches_and_closes(tmp_path: Path) -> None:
    """Workspace Overview lists active workspaces, skips hidden special windows, switches workspace, and closes."""
    dispatched: list[str] = []

    def answer(req: str) -> bytes:
        dispatched.append(req)
        if req == "j/clients":
            return _clients()
        if req == "j/monitors all":
            return json.dumps([MONITOR]).encode()
        return b"[]" if req.startswith("j/") else b"ok"

    def prepare(session: Session) -> None:
        hypr = FakeHyprland(session.runtime_dir, answer)
        cleanups.append(hypr.close)

    cleanups: list[object] = []
    try:
        with running(
            tmp_path,
            config(),
            command=[str(BINARY)],
            extra_env={"HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE},
            prepare=prepare,
        ) as shell:
            assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

            assert shell.request("overview") == {"open": True}
            assert wait_for(lambda: bool(shell.showing("Workspace Overview", "label")))
            assert wait_for(lambda: bool(shell.showing("Workspace 1", "button")))
            assert shell.showing("Workspace 2", "button")
            assert shell.showing("Build terminal", "label")
            assert shell.showing("NeoDesk Docs", "label")
            assert not shell.showing("Hidden overlay", "label"), "hidden special workspace stays invisible"
            assert shell.showing("+ New workspace (3)", "button")

            # Click Workspace 2 header: dispatches workspace switch and hides overview.
            shell.act("Workspace 2", "button")
            assert wait_for(lambda: not shell.showing("Workspace Overview", "label"))
            assert any("hl.dsp.focus({ workspace = 2 })" in req for req in dispatched)

            # Re-open and close cleanly via Escape.
            assert shell.request("overview") == {"open": True}
            assert wait_for(lambda: bool(shell.showing("Workspace Overview", "label")))
            shell.key("Escape")
            assert wait_for(lambda: not shell.showing("Workspace Overview", "label"))
    finally:
        for fn in cleanups:
            if callable(fn):
                fn()
