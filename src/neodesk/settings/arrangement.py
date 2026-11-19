"""Where a dragged screen lands: touching another screen's edge, never overlapping one."""

from collections.abc import Sequence

from neodesk.settings.controls import Screen

ALIGN_PX = 64  # within this many logical pixels, edges line up
SHARED_PX = 100  # neighbouring screens share at least this much edge


def _overlaps(a: Screen, b: Screen) -> bool:
    return a.x < b.x + b.width and b.x < a.x + a.width and a.y < b.y + b.height and b.y < a.y + a.height


def _clamp(value: int, low: int, high: int) -> int:
    return max(low, min(high, value))


def _align(value: int, *targets: int) -> int:
    return next((t for t in targets if abs(value - t) <= ALIGN_PX), value)


def snap(moving: Screen, x: int, y: int, others: Sequence[Screen]) -> tuple[int, int]:
    """The free spot touching another screen nearest to where ``moving`` was dropped (its top-left at x, y)."""
    if not others:
        return 0, 0
    candidates = []
    for o in others:
        # Beside: the screens must share part of an edge, or the pointer cannot cross between them.
        row = _clamp(
            _align(y, o.y, o.y + o.height - moving.height), o.y - moving.height + SHARED_PX, o.y + o.height - SHARED_PX
        )
        column = _clamp(
            _align(x, o.x, o.x + o.width - moving.width), o.x - moving.width + SHARED_PX, o.x + o.width - SHARED_PX
        )
        candidates += [
            (o.x + o.width, row),
            (o.x - moving.width, row),
            (column, o.y + o.height),
            (column, o.y - moving.height),
        ]
    free = [
        (cx, cy)
        for cx, cy in candidates
        if not any(_overlaps(Screen(moving.name, cx, cy, moving.width, moving.height), o) for o in others)
    ]
    return min(free or candidates, key=lambda p: ((p[0] - x) ** 2 + (p[1] - y) ** 2, p))
