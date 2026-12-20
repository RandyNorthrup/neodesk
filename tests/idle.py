# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Timings are judged only on an idle machine.

A test or measurement whose result is a time (a frame rate, a tooltip that must show before GTK's hover wait, a
burst caught half way) says nothing about NeoDesk when other work holds the processor: on the owner's two cores a
workspace build or another suite raised the load to 10-15 and such checks failed although nothing was wrong. They
require an idle machine first and fail with "machine busy" otherwise, never with a false behaviour failure.
"""

import time
from pathlib import Path

import pytest

IDLE_LOAD = 1.5  # the 1-minute load average at most (the owner's machine: 2 cores, 4 threads)
LOADAVG = Path("/proc/loadavg")
POLL_S = 5.0
SETTLE_WAIT_S = 180.0  # how long a timing waits for the load average to settle before it says "machine busy"


def load() -> float:
    """The 1-minute load average."""
    return float(LOADAVG.read_text(encoding="ascii").split()[0])


def busy() -> str | None:
    """Why timings cannot be judged now (None: the machine is idle)."""
    current = load()
    return f"machine busy (load {current:.2f} > {IDLE_LOAD})" if current > IDLE_LOAD else None


def require_idle(what: str, wait_s: float = SETTLE_WAIT_S) -> None:
    """Fail with "machine busy" unless the machine is idle within ``wait_s``: ``what`` is a timing.

    It waits first: the 1-minute average still carries the test run's own start (pytest, the test session's compositor
    and processes) for a minute or two after the processor is free again, and a check made at once failed every time.
    """
    deadline = time.monotonic() + wait_s
    while (reason := busy()) is not None:
        if time.monotonic() > deadline:
            pytest.fail(f"{reason}: {what} is judged only on an idle machine", pytrace=False)
        time.sleep(POLL_S)


def wait_idle(timeout_s: float = 900.0) -> float:
    """Wait (up to ``timeout_s``) for the machine to be idle, for a measurement; the load then. SystemExit if never."""
    deadline = time.monotonic() + timeout_s
    while (reason := busy()) is not None:
        if time.monotonic() > deadline:
            msg = f"{reason}: no timings taken"
            raise SystemExit(msg)
        time.sleep(POLL_S)
    return load()
