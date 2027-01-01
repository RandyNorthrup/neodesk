"""How the letters of a free font get the sizes of a Windows font."""

import bisect
import math
import string
import tempfile
import unicodedata
from collections.abc import Callable, Iterable, Mapping, Sequence
from pathlib import Path
from typing import NamedTuple

from common import FONTS, Font, Point
from fontTools import subset
from fontTools.ttLib import TTFont
from source import Drawing, Source, bounds
from target import Target

# Characters whose strokes reach from edge to edge
FILL = set("/\\_-\u00ad\u2010\u2011\u2012\u2013\u2014\u2015\u2212\u203e\u00af\u2017=+")
FRAMES, BLOCKS, SHAPES = range(0x2500, 0x2580), range(0x2580, 0x25A0), range(0x25A0, 0x2600)
FRAME_AND_BLOCKS = range(FRAMES.start, BLOCKS.stop)
# The full height ones: a line and a block
FULL_LINE, FULL_BLOCK = 0x2502, 0x2588
LATIN = range(0x21, 0x250)
WESTERN = 0x100

# The number of letters and digits that a font of a western script has at least
MOST_LETTERS = 40
WIDTH_STEPS, WEIGHT_STEPS = 7, 8
# Strokes are moved by at most this part of the em, and not at all below half a unit
MOST_GROWTH, LEAST_GROWTH = 0.045, 0.5
# A corner sharper than this keeps its place; one above it moves as if it was at most as sharp as the second number
SHARPEST, SHARP = 0.12, 0.4
LEAST_SLANT = 0.02
# How much narrower and wider letters get than the rest of their font
AS_THEY_ARE, FITTED = (0.9, 1.1), (0.86, 1.16)
PICTURES = (0.4, 1.6)
FILLED = (0.4, 2.5)


class Place(NamedTuple):
    """Where a character goes: horizontal scale, shift, and the new advance."""

    scale: float
    shift: float
    advance: float


def limit(value: float, lowest: float, highest: float) -> float:
    """Bring a value between two others."""
    return min(max(value, lowest), highest)


def narrow_down(lowest: float, highest: float, steps: int, too_low: Callable[[float], bool]) -> float:
    """Halve an interval again and again; return the last middle."""
    middle = lowest
    for _ in range(steps):
        middle = (lowest + highest) / 2
        if too_low(middle):
            lowest = middle
        else:
            highest = middle
    return middle


def reduced(font: Font, codes: Iterable[int], path: Path) -> None:
    """Write a font with only these characters."""
    maker = subset.Subsetter(subset.Options(layout_features=[], hinting=False, notdef_outline=True))
    maker.populate(unicodes=codes)
    maker.subset(font)
    font.save(path)


def fit_axes(path: str, target: Target, fixed: Mapping[str, float], stem: float) -> dict[str, float]:
    """Find the width and weight at which the letters of a variable font are as wide, its stems as thick as wanted."""
    probe = TTFont(FONTS / path, lazy=True)
    if "fvar" not in probe:
        return {}
    axes = {axis.axisTag: (axis.minValue, axis.maxValue) for axis in probe["fvar"].axes}
    codes = [ord(letter) for letter in string.ascii_letters + string.digits]
    codes = [code for code in codes if code in target.widths and code in probe.getBestCmap()]
    place: dict[str, float] = {}
    if len(codes) < MOST_LETTERS:  # a font of another script: the usual width and weight
        if "wdth" in axes:
            place["wdth"] = 100
        if "wght" in axes:
            place["wght"] = limit(target.weight, *axes["wght"])
        return place | dict(fixed)
    place.update(fixed)
    with tempfile.TemporaryDirectory() as folder:
        small = Path(folder) / "probe.ttf"
        reduced(TTFont(FONTS / path), codes, small)

        def state(tag: str, value: float) -> tuple[float, float]:
            """Give the horizontal scale that the letters would need, and how thick their stems were then."""
            source = Source(small, place | {tag: value})
            scale = target.top("x") / source.height("x")
            ratios = sorted(
                target.widths[code] / (source.advance(code) * scale) for code in codes if code in source.cmap
            )
            wider = ratios[len(ratios) // 2]
            return wider, source.stem() * scale * wider

        for _ in range(2):
            if "wdth" in axes and "wdth" not in fixed:
                width = narrow_down(*axes["wdth"], WIDTH_STEPS, lambda value: state("wdth", value)[0] > 1)
                place["wdth"] = round(width, 1)
            if "wght" in axes and "wght" not in fixed:
                weight = narrow_down(*axes["wght"], WEIGHT_STEPS, lambda value: state("wght", value)[1] < stem)
                place["wght"] = round(weight)
    return place


def elsewhere(ring: Sequence[Point], i: int, step: int) -> Point | None:
    """Find the next point of a contour in one direction that isn't at the same place."""
    places = (ring[(i + step * k) % len(ring)] for k in range(1, len(ring)))
    return next((place for place in places if place != ring[i]), None)


def moved(before: Point, corner: Point, after: Point, by: Point) -> Point:
    """Move a corner of an outline outward, so that both its edges go by half of what is given."""
    (x, y), length, next_length = corner, math.dist(before, corner), math.dist(corner, after)
    ux, uy = (x - before[0]) / length, (y - before[1]) / length
    vx, vy = (after[0] - x) / next_length, (after[1] - y) / next_length
    # normals to the left of the direction point outward on a clockwise outline
    turn = 1 + ux * vx + uy * vy
    if turn < SHARPEST:
        return corner
    turn = max(turn, SHARP)
    return x - (uy + vy) / turn * by[0] / 2, y + (ux + vx) / turn * by[1] / 2


def grow(points: list[Point], ends: Sequence[int], by: Point) -> list[Point]:
    """Move the edges of an outline apart: upright strokes get thicker by the first number, level ones by the second.

    Outer contours run clockwise.
    """
    if abs(by[0]) < LEAST_GROWTH and abs(by[1]) < LEAST_GROWTH:
        return points
    out, start = [], 0
    for end in ends:
        ring = points[start : end + 1]
        for i, corner in enumerate(ring):
            before, after = elsewhere(ring, i, -1), elsewhere(ring, i, 1)
            out.append(moved(before, corner, after, by) if before and after else corner)
        start = end + 1
    return out


def gap(points: Sequence[Point], ends: Sequence[int]) -> float:
    """Measure the smallest space between parts that lie above each other, such as the dot and the stem of an i."""
    spans, start = [], 0
    for end in ends:
        ys = [y for _, y in points[start : end + 1]]
        spans.append((min(ys), max(ys)))
        start = end + 1
    best, top = 1e9, math.inf
    for low, high in sorted(spans):
        if low > top:
            best = min(best, low - top)
        top = high if top == math.inf else max(top, high)
    return best


class Fit:
    """How a glyph of a free font goes into the new font."""

    def __init__(self, source: Source, target: Target, em: int, *, keep: bool) -> None:
        """Compare the letters of both fonts."""
        self.source, self.target, self.em, self.keep = source, target, em, keep
        self.scale = em / target.em
        self.unit = em / source.em
        # horizontal scale, and the vertical one of capital letters
        self.wide = self.high = self.unit
        self.shear = 0.0
        self.stem: float | None = None
        self.growth: Point = (0.0, 0.0)
        # heights of small letters here and in the new font
        self.steps: list[Point] = []
        # characters that didn't get their width, and what they lack
        self.squeezed: list[tuple[str, float]] = []
        # scales of the pictures in a font of pictures, which has no letters
        self.even: dict[int, float] = {}
        x, capital, below, above = (source.box(letter) for letter in "xHpd")
        self.pictures = not (x and capital and below and above)
        if x and capital and below and above:
            self.compare(x.top, capital.top, below.bottom, above.top)

    def compare(self, x: float, capital: float, below: float, above: float) -> None:
        """Take the scales from the heights of letters."""
        source, target = self.source, self.target
        self.high = target.top("H") * self.scale / capital if capital else self.unit
        # Base line, x-height, ascender, and descender are all brought to their places.
        self.steps = [
            (below, target.bottom("p") * self.scale),
            (0.0, 0.0),
            (x, target.top("x") * self.scale),
            (above, target.top("d") * self.scale),
        ]
        if not self.keep:
            shear = math.tan(math.radians(-target.angle)) - math.tan(math.radians(-source.angle))
            self.shear = shear if abs(shear) >= LEAST_SLANT else 0.0
        letters = [code for code in LATIN if code in target.widths and code in source.cmap]
        letters = [code for code in letters if unicodedata.category(chr(code)).startswith("L")]
        ratios = sorted(target.widths[code] * self.scale / max(source.advance(code), 1) for code in letters)
        if ratios:
            self.wide = ratios[len(ratios) // 2]
        if ord("l") in source.cmap:
            self.stem = source.stem()
        if self.stem and not self.keep:
            most = MOST_GROWTH * self.em
            upright = target.upright * self.em - self.stem * self.wide
            level = target.level * self.em - source.bar() * self.high
            self.growth = limit(upright, -most, most), limit(level, -most, most)

    def thicken(self, code: int, scale: float) -> Point:
        """Return what the strokes of a character lack after it was made wider or narrower."""
        mark = unicodedata.category(chr(code)) in {"Mn", "Me"}
        if self.keep or not self.stem or mark or code in FRAME_AND_BLOCKS or code in SHAPES or chr(code) in FILL:
            return 0.0, 0.0
        return self.growth[0] + self.stem * (self.wide - scale), self.growth[1]

    def vertical(self, code: int) -> Callable[[float], float]:
        """Return the function for the heights of a character."""
        if self.pictures:
            return self.centered(code)
        if code in FRAME_AND_BLOCKS and (whole := FULL_LINE if code in FRAMES else FULL_BLOCK) in self.source.cmap:
            return self.whole_line(whole)
        scale = self.unit
        if not self.keep:
            category = unicodedata.category(chr(code))
            if category in {"Ll", "Mn", "Lm"} or self.is_old_digit(code):
                return self.small_letter
            scale = self.high
            if category == "Nd" and code < WESTERN and ord("0") in self.source.cmap:
                scale = self.target.top("0") * self.em / self.target.em / self.source.height("0")
        return lambda y: y * scale

    def centered(self, code: int) -> Callable[[float], float]:
        """Put a picture at the middle of the capital letters."""
        points = self.source.character(code).points
        half = sum(bounds(points)[1::2]) / 2 if points else 0.0
        middle, scale = self.target.top("H") * self.scale / 2, self.even.get(code, self.unit)
        return lambda y: middle + (y - half) * scale

    def whole_line(self, whole: int) -> Callable[[float], float]:
        """Make a character that is as high as a line in the free font as high as a line of the new font."""
        box = bounds(self.source.character(whole).points)
        top = self.target.win[0] * self.em / self.target.em
        low = -self.target.win[1] * self.em / self.target.em
        return lambda y: low + (y - box.bottom) * (top - low) / (box.top - box.bottom)

    def is_old_digit(self, code: int) -> bool:
        """Tell whether a character is a digit that is hardly higher than an x."""
        lower = 0.95
        return chr(code) in string.digits and self.source.height("0") < lower * self.source.height("H")

    def small_letter(self, y: float) -> float:
        """Bring a height in a small letter to its place."""
        i = int(limit(bisect.bisect_right([here for here, _ in self.steps], y) - 1, 0, len(self.steps) - 2))
        (here, there), (next_here, next_there) = self.steps[i : i + 2]
        return there + (y - here) * (next_there - there) / (next_here - here)

    def place(self, code: int, width: float | None) -> Place:
        """Bring a character to a width. Without one it is one that the Windows font doesn't have."""
        drawing = self.source.character(code)
        if self.pictures:
            return self.place_picture(code, drawing, width)
        if width is None:
            return Place(self.wide, 0.0, drawing.advance * self.wide)
        if unicodedata.category(chr(code)) in {"Mn", "Me"} or drawing.advance == 0 or width == 0:
            # A mark stands at the left edge of its place or, if it takes none, to the left of it.
            shift = width - drawing.advance * self.wide if width == 0 and drawing.advance != 0 else 0.0
            return Place(self.wide, shift, width)
        want = width / drawing.advance
        if (code in FRAME_AND_BLOCKS or chr(code) in FILL) and FILLED[0] < want / self.wide < FILLED[1]:
            return Place(want, 0.0, width)
        if self.keep and abs(width - drawing.advance * self.unit) <= max(self.unit, 1) / 2:
            return Place(self.unit, 0.0, width)
        return self.place_letter(code, drawing, width, want)

    def place_picture(self, code: int, drawing: Drawing, width: float | None) -> Place:
        """Scale a picture evenly, to its width."""
        if not width:
            self.even[code] = self.unit
            return Place(self.unit, 0.0, drawing.advance * self.unit if width is None else width)
        lowest, highest = (part * self.unit for part in PICTURES)
        scale = limit(width / drawing.advance, lowest, highest) if drawing.advance else self.unit
        if drawing.points:
            box = bounds(drawing.points)
            if (box.right - box.left) * scale > width:
                scale = width / (box.right - box.left)
        self.even[code] = scale
        return Place(scale, (width - drawing.advance * scale) / 2, width)

    def place_letter(self, code: int, drawing: Drawing, width: float, want: float) -> Place:
        """Scale a letter as far as it still goes with the others, and center it in its place."""
        usual, (lowest, highest) = (self.unit, AS_THEY_ARE) if self.keep else (self.wide, FITTED)
        scale = limit(want, usual * lowest, usual * highest)
        box = bounds(drawing.points) if drawing.points else None
        advance = drawing.advance
        if scale > want and box and box.left >= -0.02 * advance and box.right <= 1.02 * advance:
            # Stays wider than its place: at least it must not run into its neighbors.
            scale = max(want, min(scale, 0.94 * width / (box.right - box.left)))
        if abs(scale - want) > 1e-6:  # noqa: PLR2004 - more than what the calculation loses
            self.squeezed.append((chr(code), round(want / usual, 2)))
        if scale > want and box:
            return Place(scale, (width - (box.left + box.right) * scale) / 2, width)
        return Place(scale, (width - advance * scale) / 2, width)
