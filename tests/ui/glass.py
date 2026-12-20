# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The glass audit's judgement: is anything readable through a panel, or drawn where no panel is?

The owner's rule (2026-11-23): glass panels are frosted. What is behind a panel is blurred, never readable through it,
and nothing shows outside the panels but what is meant to: no halo, no stale surface, no blur past a rounded corner,
no visible catcher. The dimmed backdrop behind All applications and Settings dims only, by design, and the resting
orb glows, by design.

The facts come from ``crates/neodesk-test-glass`` (six screenshots: the resting desktop and the state being audited,
each over the light test pattern, white and black), per square block of the screen:

* coverage: how much of the wallpaper is hidden by what is drawn over it (0 nothing drawn, 1 opaque);
* changed: the share of the block that differs from the resting desktop;
* the sharpness of the wallpaper as seen through what is drawn there (how much of it comes through is divided out,
  pixel by pixel): 1 for bare wallpaper and behind clear glass, about 0 behind frosted glass (blurred away); where
  almost nothing comes through, nothing can be read and nothing is judged;
* frost outside: the share of its pixels blurred where nothing covers them (frost past what a panel draws).

The judgement, block by block:

* **glass** is what the state drew (changed) that covers at least ``GLASS_COVERAGE``;
* **frosted**: inside each glass panel, over the whole panel and over each window of it, the sharp share stays under
  ``SHARP_MAX``: clear glass lets it all through sharp (1.0);
* **nothing else drawn**: a changed block that is neither glass nor its rim (``RIM_BLOCKS``), nor the bar, nor the
  orb's place, nor (where the state dims the desktop) the uniform dimming, is a defect: a halo, a stale or
  half-drawn surface, a catcher that shows;
* **no frost outside a panel**: pixel by pixel, wherever the wallpaper is blurred something covers it; a block with
  more than ``FROST_OUTSIDE_MAX`` of its pixels blurred and uncovered is frost past a panel's shape (blur past its
  rounded corners, a blurred box beside it), however thin: the rim allowance does not apply.
"""

import statistics
import subprocess
from collections import deque
from dataclasses import dataclass, field
from pathlib import Path

BLOCK = 8  # device pixels (4 logical pixels at the owner's scale 2)
GLASS_COVERAGE = 0.5  # the dimmed backdrop covers 0.35; glass panels 0.55 (the switcher) and more
CHANGED = 0.5  # of the block's pixels differ from the resting desktop: something new is drawn there
DRAWN = 0.05  # a block with more of its pixels changed than this has something drawn on it
RIM_BLOCKS = 1  # a panel's border and antialiased edge, beside its glass (4 logical pixels)
SHARP_MAX = 0.2  # measured 2026-11-23: clear glass 1.00, frosted 0.00 (0.03 at most in a 48 px window)
DETAIL_MIN = (
    2.0e4  # the pattern's detail (sum of its squared high-pass) a region needs to be judged (a tooltip has 2e5)
)
WINDOW_BLOCKS = 12  # frost is judged over each panel and over windows of 12x12 blocks (48 logical pixels)
DIM_BAND = 0.04  # in a dimmed state, a block whose coverage is this close to the dimming's is the dimming
COVERED = 0.2  # frost alone hides about 0.1 of the wallpaper (the compositor darkens what it blurs); a border more
FROST_OUTSIDE_MAX = 0.25  # a panel's antialiased edge leaves a few pixels in a block; blur past a corner fills it


@dataclass(frozen=True)
class Block:
    """One block's facts (see the module's description)."""

    coverage: float
    rest_coverage: float
    changed: float
    cross: float
    detail: float
    frost_outside: float


@dataclass
class Grid:
    """The screen in blocks, row by row."""

    columns: int
    rows: int
    block: int
    blocks: list[Block]

    def at(self, column: int, row: int) -> Block:
        """The block at (column, row)."""
        return self.blocks[row * self.columns + column]

    def box(self, cells: set[tuple[int, int]], scale: int) -> tuple[int, int, int, int]:
        """The bounding box of ``cells`` in logical pixels (x, y, width, height)."""
        xs, ys = [c for c, _ in cells], [r for _, r in cells]
        size = self.block // scale
        return min(xs) * size, min(ys) * size, (max(xs) - min(xs) + 1) * size, (max(ys) - min(ys) + 1) * size


Box = tuple[int, int, int, int]  # x, y, width, height in logical pixels


@dataclass
class Verdict:
    """What the audit found in one state."""

    panels: list[Box] = field(default_factory=list)
    sharp: list[tuple[Box, float]] = field(default_factory=list)  # each panel's sharpest window
    unfrosted: list[tuple[Box, float]] = field(default_factory=list)
    stray: list[Box] = field(default_factory=list)
    frost_outside: list[Box] = field(default_factory=list)
    over_orb: list[Box] = field(default_factory=list)  # panels reaching into the resting orb's place

    @property
    def defects(self) -> list[str]:
        """Each defect found, in words (empty: none)."""
        found = [
            f"detail readable through the glass at {box} (sharp share {share:.2f})" for box, share in self.unfrosted
        ]
        found += [f"drawn outside every panel at {box}" for box in self.stray]
        found += [f"frost outside every panel at {box}" for box in self.frost_outside]
        found += [f"a panel reaches over the resting orb at {box}" for box in self.over_orb]
        return found


def measure(tool: Path, rest: tuple[Path, Path, Path], state: tuple[Path, Path, Path], dimming: float = 0.0) -> Grid:
    """Run the measuring tool on the six screenshots (pattern, white, black for the rest, then the state).

    ``dimming`` is what dims the whole screen in the state (All applications' and Settings' backdrop): a pixel is
    drawn on when it hides ``COVERED`` more than that.
    """
    argv = [str(tool), str(BLOCK), str(dimming + COVERED), *(str(p) for p in rest), *(str(p) for p in state)]
    out = subprocess.run(argv, capture_output=True, text=True, check=True).stdout.splitlines()  # noqa: S603 - the repository's own tool
    columns, rows, block = (int(word) for word in out[0].split())
    blocks = [Block(*(float(word) for word in line.split())) for line in out[1:]]
    if len(blocks) != columns * rows:
        msg = f"the measuring tool gave {len(blocks)} blocks for a {columns}x{rows} grid"
        raise ValueError(msg)
    return Grid(columns, rows, block, blocks)


def _components(cells: set[tuple[int, int]]) -> list[set[tuple[int, int]]]:
    """``cells`` in 4-connected groups."""
    left, groups = set(cells), []
    while left:
        start = left.pop()
        group, queue = {start}, deque([start])
        while queue:
            c, r = queue.popleft()
            for near in ((c + 1, r), (c - 1, r), (c, r + 1), (c, r - 1)):
                if near in left:
                    left.discard(near)
                    group.add(near)
                    queue.append(near)
        groups.append(group)
    return groups


def _grown(cells: set[tuple[int, int]], by: int) -> set[tuple[int, int]]:
    return {(c + dc, r + dr) for c, r in cells for dc in range(-by, by + 1) for dr in range(-by, by + 1)}


def _inside(cells: set[tuple[int, int]]) -> set[tuple[int, int]]:
    """The cells whose eight neighbours are all in ``cells`` (the panel without its edge)."""
    return {(c, r) for c, r in cells if all((c + dc, r + dr) in cells for dc in (-1, 0, 1) for dr in (-1, 0, 1))}


def _sharp_share(grid: Grid, cells: set[tuple[int, int]]) -> float | None:
    """How sharp the wallpaper seen through ``cells`` is (1 as at rest, 0 blurred); None with too little to judge."""
    blocks = [grid.at(c, r) for c, r in cells]
    detail = sum(b.detail for b in blocks)
    if detail < DETAIL_MIN:
        return None
    return sum(b.cross for b in blocks) / detail


def judge(grid: Grid, scale: int, exempt: set[tuple[int, int]], *, dimmed: bool) -> Verdict:
    """The verdict on one state; ``exempt`` blocks are the bar's and the orb's (what they show is theirs)."""
    every = {(c, r) for r in range(grid.rows) for c in range(grid.columns)} - exempt
    glass = {(c, r) for c, r in every if grid.at(c, r).changed >= CHANGED and grid.at(c, r).coverage >= GLASS_COVERAGE}
    verdict = Verdict()
    for panel in _components(glass):
        verdict.panels.append(grid.box(panel, scale))
        inner = _inside(panel)
        windows: dict[tuple[int, int], set[tuple[int, int]]] = {}
        for c, r in inner:
            windows.setdefault((c // WINDOW_BLOCKS, r // WINDOW_BLOCKS), set()).add((c, r))
        regions = [inner, *windows.values()]  # the whole panel (a small one has no full window), then its windows
        shares = [(share, cells) for cells in regions if (share := _sharp_share(grid, cells)) is not None]
        if shares:
            share, cells = max(shares, key=lambda found: found[0])
            verdict.sharp.append((grid.box(cells, scale), share))
            if share > SHARP_MAX:
                verdict.unfrosted.append((grid.box(cells, scale), share))
    outside = every - _grown(glass, RIM_BLOCKS)
    dimming = dimming_of(grid, exempt) if dimmed else None

    def stray(c: int, r: int) -> bool:
        block = grid.at(c, r)
        if block.changed < DRAWN:
            return False
        return dimming is None or abs(block.coverage - block.rest_coverage - dimming) > DIM_BAND

    verdict.stray = [grid.box(group, scale) for group in _components({cell for cell in outside if stray(*cell)})]
    frosted = {(c, r) for c, r in every if grid.at(c, r).frost_outside > FROST_OUTSIDE_MAX}
    verdict.frost_outside = [grid.box(group, scale) for group in _components(frosted)]
    return verdict


def dimming_of(grid: Grid, exempt: set[tuple[int, int]]) -> float:
    """How much more of the wallpaper the state hides than the resting desktop, outside its panels (the median)."""
    every = {(c, r) for r in range(grid.rows) for c in range(grid.columns)} - exempt
    glass = {(c, r) for c, r in every if grid.at(c, r).changed >= CHANGED and grid.at(c, r).coverage >= GLASS_COVERAGE}
    outside = every - _grown(glass, RIM_BLOCKS)
    return statistics.median(grid.at(c, r).coverage - grid.at(c, r).rest_coverage for c, r in outside)


def blocks_in(grid: Grid, box: Box, scale: int) -> set[tuple[int, int]]:
    """The blocks touching ``box`` (logical pixels)."""
    x, y, w, h = box
    size = grid.block / scale
    first_c, first_r = int(x // size), int(y // size)
    last_c, last_r = int((x + w - 1) // size), int((y + h - 1) // size)
    return {
        (c, r)
        for r in range(max(0, first_r), min(grid.rows, last_r + 1))
        for c in range(max(0, first_c), min(grid.columns, last_c + 1))
    }
