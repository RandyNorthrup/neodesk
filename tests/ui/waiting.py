"""Steps of a UI scenario that wait for what they check, not for a fixed time.

A scenario talks to real or mocked services (D-Bus, PipeWire, the compositor) whose replies arrive whenever the machine
gets to them: under load a fixed delay runs a step too early and the scenario fails although nothing is wrong.
"""

from collections.abc import Callable

from gi.repository import GLib

POLL_MS, WAIT_MS = 50, 8000


def when(ready: Callable[[], object], step: Callable[[], object]) -> None:
    """Run ``step`` once ``ready()`` holds, or after WAIT_MS if it never does (the step then reports the failure)."""
    waited = 0

    def poll() -> bool:
        nonlocal waited
        waited += POLL_MS
        if not ready() and waited < WAIT_MS:
            return True
        step()
        return False

    GLib.timeout_add(POLL_MS, poll)
