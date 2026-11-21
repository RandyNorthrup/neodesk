"""Key-to-screen latency: from the key press to the first frame of the surface it opens.

A key runs a ``neodesk`` command; the command sends the moment its process started (the kernel's record, on the
boot clock) with its request. When the surface's first frame after the request is painted, the warm host records
the difference. That is the latency the owner feels, process start-up included; ``neodesk stats`` reports it.
"""

import time
from collections import deque
from collections.abc import Mapping
from dataclasses import dataclass, field

from gi.repository import Gtk

from neodesk.ipc import JsonValue  # Gtk's version is required by whoever imports this (a surface)

SAMPLES_KEPT = 500  # per surface: enough for a percentile, bounded so the host never grows
PERCENT = 100
P95 = 95


def now() -> float:
    """The boot clock, as process start times are given (it keeps counting through suspend, as they do)."""
    return time.clock_gettime(time.CLOCK_BOOTTIME)


def started_of(args: Mapping[str, object]) -> float | None:
    """The ``started`` time a request carries (None when it has none or it is not a number)."""
    value = args.get("started")
    return float(value) if isinstance(value, int | float) and not isinstance(value, bool) else None


@dataclass
class Latency:
    """Recent key-to-screen times per surface, in milliseconds."""

    samples: dict[str, deque[float]] = field(default_factory=dict)

    def record(self, kind: str, milliseconds: float) -> None:
        """Keep one measurement."""
        self.samples.setdefault(kind, deque(maxlen=SAMPLES_KEPT)).append(milliseconds)

    def watch(self, kind: str, window: Gtk.Window, started: float | None) -> None:
        """Record ``kind`` when ``window`` paints its next frame (nothing when the request carried no start)."""
        if started is None:
            return
        clock = window.get_frame_clock()
        if clock is None:  # not realized yet: it realizes when shown, then paints
            window.connect("realize", lambda *_: self.watch(kind, window, started))
            return
        handler = 0

        def painted(*_args: object) -> None:
            clock.disconnect(handler)
            self.record(kind, (now() - started) * 1000)

        handler = clock.connect("after-paint", painted)

    def stats(self) -> dict[str, JsonValue]:
        """Count, median, 95th percentile and worst per surface."""
        found: dict[str, JsonValue] = {}
        for kind, values in self.samples.items():
            ordered = sorted(values)
            found[kind] = {
                "count": len(ordered),
                "median_ms": round(ordered[len(ordered) // 2], 1),
                "p95_ms": round(ordered[min(len(ordered) - 1, len(ordered) * P95 // PERCENT)], 1),
                "worst_ms": round(ordered[-1], 1),
            }
        return found
