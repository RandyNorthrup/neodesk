"""Helpers started with follow_lines end when NeoDesk ends, however it ends (the leaked pactl watchers)."""

import os
import subprocess
import sys
import time
from pathlib import Path

PARENT = """
import os, sys, time
from gi.repository import GLib
from neodesk.settings.backends.tools import follow_lines
process = follow_lines(["sleep", "300"], lambda _line: None)
print(process.get_identifier(), flush=True)
time.sleep(0.3)
os.kill(os.getpid(), 9)  # the hardest way to die: no cleanup runs at all
"""
GONE_WITHIN_S = 3.0


def alive(pid: int) -> bool:
    try:
        state = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8").rsplit(")", 1)[1].split()[0]
    except OSError:
        return False
    return state != "Z"


def test_a_followed_program_dies_with_its_parent() -> None:
    root = Path(__file__).parents[2]
    env = os.environ | {"PYTHONPATH": str(root / "src")}
    with subprocess.Popen(  # noqa: S603 - this interpreter and the script above
        [sys.executable, "-c", PARENT], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env
    ) as parent:
        assert parent.stdout is not None
        child = int(parent.stdout.readline().strip())  # only the first line: a leaked helper keeps the pipe open
        parent.wait()
    deadline = time.monotonic() + GONE_WITHIN_S
    while alive(child) and time.monotonic() < deadline:
        time.sleep(0.05)
    leaked = alive(child)
    if leaked:
        os.kill(child, 9)  # do not leave it behind
    assert not leaked, "the helper outlived its parent"
