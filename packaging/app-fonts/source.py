"""A free font at one place of its design space, with plain outlines and the anchors of its marks."""

import math
import unicodedata
from collections.abc import Iterable, Iterator, Mapping, Sequence
from itertools import pairwise
from pathlib import Path
from typing import NamedTuple

from common import FONTS, Point, Table
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

# How many straight lines stand for a curve
CURVE_STEPS = 12
# A level line through an outline is moved by this, so that it meets no corner
OFF_CORNERS = 0.137
# Lookup types of GPOS
MARK_TO_BASE, MARK_TO_MARK = 4, 6

# Letters like the capital I, which get level strokes in some fonts, and J with one to the left
LIKE_I = {"I", "\u0406", "\u0399", "\u04c0"}
LIKE_J = {0x4A, 0x408}
# How far the thickness of an I in another letter may be off
SAME_STEM = 3

# A class of marks: number of the lookup, subtable, number of the class
type MarkClass = tuple[int, int, int]


class Drawing(NamedTuple):
    """The outline of a glyph. A flag is odd for a point on the outline; ends are the last points of the contours."""

    advance: float
    points: list[Point]
    flags: list[int]
    ends: list[int]


class Bounds(NamedTuple):
    """The edges of an outline."""

    left: float
    bottom: float
    right: float
    top: float


def bounds(points: Iterable[Point]) -> Bounds:
    """Find the edges of an outline. Curves of the letters used here have their extremes on points."""
    xs, ys = zip(*points, strict=True)
    return Bounds(min(xs), min(ys), max(xs), max(ys))


def contours(drawing: Drawing) -> Iterator[tuple[list[Point], list[int]]]:
    """Give the points and flags of one contour after the other."""
    start = 0
    for end in drawing.ends:
        yield drawing.points[start : end + 1], drawing.flags[start : end + 1]
        start = end + 1


def polyline(points: Sequence[Point], flags: Sequence[int]) -> list[Point]:
    """Turn a closed contour into short straight lines."""
    ring = [(point, flag & 1) for point, flag in zip(points, flags, strict=True)]
    full: list[tuple[Point, int]] = []
    for (point, on), (after, after_on) in zip(ring, ring[1:] + ring[:1], strict=True):
        full.append((point, on))
        if not on and not after_on:
            full.append((((point[0] + after[0]) / 2, (point[1] + after[1]) / 2), 1))
    while not full[0][1]:
        full.append(full.pop(0))
    full.append(full[0])
    line, i = [full[0][0]], 1
    while i < len(full):
        if full[i][1]:
            line.append(full[i][0])
            i += 1
            continue
        a, b, c = line[-1], full[i][0], full[i + 1][0]
        for t in (step / CURVE_STEPS for step in range(1, CURVE_STEPS + 1)):
            x = (1 - t) ** 2 * a[0] + 2 * t * (1 - t) * b[0] + t * t * c[0]
            y = (1 - t) ** 2 * a[1] + 2 * t * (1 - t) * b[1] + t * t * c[1]
            line.append((x, y))
        i += 2
    return line


def crossings(drawing: Drawing, y: float) -> list[float]:
    """Find where a level line meets an outline."""
    y += OFF_CORNERS
    xs = []
    for points, flags in contours(drawing):
        for (x0, y0), (x1, y1) in pairwise(polyline(points, flags)):
            if (y0 <= y) != (y1 <= y):
                xs.append(x0 + (y - y0) * (x1 - x0) / (y1 - y0))
    return sorted(xs)


def anchor(record: Table) -> Point:
    """Read the place of an anchor."""
    return record.XCoordinate, record.YCoordinate


class Source:
    """One free font."""

    def __init__(self, path: str | Path, axes: Mapping[str, float] | None = None) -> None:
        """Read a font from the folder of the free fonts."""
        font = TTFont(FONTS / path)
        if "fvar" in font:
            place = {axis.axisTag: axis.defaultValue for axis in font["fvar"].axes}
            place.update(axes or {})
            font = instantiateVariableFont(font, place, inplace=True, updateFontNames=False)
        self.font = font
        self.em: int = font["head"].unitsPerEm
        self.cmap: dict[int, str] = font.getBestCmap()
        self.glyphs = font.getGlyphSet()
        self.drawings: dict[str, Drawing] = {}
        self.angle = float(font["post"].italicAngle)
        # bases[glyph] = {class: place}, marks[glyph] = [(class, place)], on marks: stacks[glyph] = {class: place}
        self.bases: dict[str, dict[MarkClass, Point]] = {}
        self.marks: dict[str, list[tuple[MarkClass, Point]]] = {}
        self.stacks: dict[str, dict[MarkClass, Point]] = {}
        self.read_marks()

    def advance(self, code: int) -> float:
        """Return the width of a character."""
        width: float = self.glyphs[self.cmap[code]].width
        return width

    def outline(self, name: str) -> Drawing:
        """Return a glyph straight from the font, without references."""
        if name not in self.drawings:
            recording = DecomposingRecordingPen(self.glyphs)
            self.glyphs[name].draw(recording)
            pen = TTGlyphPen(None)
            cubic = "CFF " in self.font
            recording.replay(Cu2QuPen(pen, self.em / 2000, reverse_direction=True) if cubic else pen)
            made = pen.glyph(dropImpliedOnCurves=False)
            drawing = Drawing(self.glyphs[name].width, [], [], [])
            if made.numberOfContours:
                points = [(float(x), float(y)) for x, y in made.coordinates]
                drawing = Drawing(drawing.advance, points, list(made.flags), list(made.endPtsOfContours))
            self.drawings[name] = drawing
        return self.drawings[name]

    def character(self, code: int) -> Drawing:
        """Return the outline of a character."""
        return self.outline(self.cmap[code])

    def stem(self) -> float:
        """Measure how thick the l is, at the middle of its height."""
        drawing = self.character(ord("l"))
        box = bounds(drawing.points)
        xs = crossings(drawing, box.bottom + (box.top - box.bottom) * 0.5)
        return xs[1] - xs[0]

    def bar(self) -> float:
        """Measure how thick the level stroke of the H is, on an upright line through its middle."""
        drawing = self.character(ord("H"))
        box = bounds(drawing.points)
        turned = drawing._replace(points=[(y, x) for x, y in drawing.points])
        ys = crossings(turned, (box.left + box.right) / 2)
        return ys[1] - ys[0]

    def box(self, letter: str) -> Bounds | None:
        """Return the edges of a letter, if the font has it."""
        return bounds(self.character(ord(letter)).points) if ord(letter) in self.cmap else None

    def height(self, letter: str) -> float:
        """Return the upper edge of a letter that the font has."""
        return bounds(self.character(ord(letter)).points).top

    def read_marks(self) -> None:
        """Read where marks go on letters and on other marks."""
        table = self.font["GPOS"].table if "GPOS" in self.font else None
        if not table or not table.LookupList or not table.FeatureList:
            return
        features = [record for record in table.FeatureList.FeatureRecord if record.FeatureTag in {"mark", "mkmk"}]
        for number in sorted({i for record in features for i in record.Feature.LookupListIndex}):
            for part in table.LookupList.Lookup[number].SubTable:
                self.read_mark_lookup(number, getattr(part, "ExtSubTable", part))

    def read_mark_lookup(self, number: int, table: Table) -> None:
        """Read a part of a lookup that places marks."""
        if table.LookupType == MARK_TO_BASE:
            marks = zip(table.MarkCoverage.glyphs, table.MarkArray.MarkRecord, strict=False)
            records = [record.BaseAnchor for record in table.BaseArray.BaseRecord]
            carriers, places = zip(table.BaseCoverage.glyphs, records, strict=False), self.bases
        elif table.LookupType == MARK_TO_MARK:
            marks = zip(table.Mark1Coverage.glyphs, table.Mark1Array.MarkRecord, strict=False)
            records = [record.Mark2Anchor for record in table.Mark2Array.Mark2Record]
            carriers, places = zip(table.Mark2Coverage.glyphs, records, strict=False), self.stacks
        else:
            return
        for name, record in marks:
            if record.MarkAnchor:
                self.marks.setdefault(name, []).append(((number, id(table), record.Class), anchor(record.MarkAnchor)))
        for name, anchors in carriers:
            for i, place in enumerate(anchors):
                if place:
                    places.setdefault(name, {})[number, id(table), i] = anchor(place)

    def swap(self, feature: str, codes: Iterable[int], language: str = "") -> None:
        """Take other shapes for some characters, which the font offers under a feature (of a language)."""
        table = self.font["GSUB"].table if "GSUB" in self.font else None
        if not table or not table.FeatureList:
            return
        records = table.FeatureList.FeatureRecord
        use: Iterable[int] = range(len(records))
        if language:
            systems = [record for script in table.ScriptList.ScriptRecord for record in script.Script.LangSysRecord]
            use = [i for record in systems if record.LangSysTag == language for i in record.LangSys.FeatureIndex]
        lookups = {i for n in use if records[n].FeatureTag == feature for i in records[n].Feature.LookupListIndex}
        codes = [code for code in codes if code in self.cmap]
        for number in sorted(lookups):
            for part in table.LookupList.Lookup[number].SubTable:
                shapes = getattr(getattr(part, "ExtSubTable", part), "mapping", {})
                for code in codes:
                    self.cmap[code] = shapes.get(self.cmap[code], self.cmap[code])

    def widen_i(self, half: float, *, leans: bool) -> None:
        """Give the capital I level strokes, as in Tahoma and Verdana: as wide as apps expect, not mistaken for an l.

        Half is half its width; in a font that leans, the slant is a part of that.
        """
        plain = self.character(ord("I"))
        if len(plain.points) != len(("lower left", "upper left", "upper right", "lower right")):
            message = "the I is not a plain bar"
            raise ValueError(message)
        height = max(y for _, y in plain.points)
        low = sorted(x for x, y in plain.points if y < height / 2)
        slant = math.tan(math.radians(-self.angle))
        if leans:
            half -= height * slant / 2
        strokes = LevelStrokes(height, self.bar(), low[1] - low[0], half, slant)
        for code, name in self.cmap.items():
            like_i = unicodedata.normalize("NFD", chr(code))[0] in LIKE_I
            if like_i or code in LIKE_J:
                drawing = self.outline(name)
                self.drawings[name] = strokes.on_i(drawing) if like_i else strokes.on_j(drawing)


class LevelStrokes(NamedTuple):
    """The level strokes at both ends of an I: height of the letter, thickness, stem, half their length, slant."""

    height: float
    thick: float
    stem: float
    half: float
    slant: float

    def on_i(self, drawing: Drawing) -> Drawing:
        """Put them on the I in a glyph; its accents stay."""
        points: list[Point] = []
        flags: list[int] = []
        ends = []
        for ring, on in contours(drawing):
            foot = sorted(x for x, y in ring if y == 0)
            if self.is_stem(ring, foot):
                middle = (foot[0] + foot[1]) / 2
                shape = [(middle + x + y * self.slant, y) for x, y in self.shape()]
                points += shape
                flags += [1] * len(shape)
            else:
                points += ring
                flags += on
            ends.append(len(points) - 1)
        return Drawing(drawing.advance, points, flags, ends)

    def is_stem(self, ring: Sequence[Point], foot: Sequence[float]) -> bool:
        """Tell whether a contour is the plain bar of an I with these points on the base line."""
        corners = 4
        return (
            len(ring) == corners
            and max(y for _, y in ring) == self.height
            and len(foot) == corners / 2
            and abs(foot[1] - foot[0] - self.stem) < SAME_STEM
        )

    def shape(self) -> list[Point]:
        """Draw an upright I around 0."""
        height, thick, stem, half, _ = self
        return [
            (-half, 0),
            (-half, thick),
            (-stem / 2, thick),
            (-stem / 2, height - thick),
            (-half, height - thick),
            (-half, height),
            (half, height),
            (half, height - thick),
            (stem / 2, height - thick),
            (stem / 2, thick),
            (half, thick),
            (half, 0),
        ]

    def on_j(self, drawing: Drawing) -> Drawing:
        """Put one at the top of a J, to its left."""
        height, thick, stem, half, slant = self
        right = max(x - y * slant for x, y in drawing.points)
        left = right - stem - 0.45 * (2 * half - stem)
        inner = right - stem / 2
        bar = [(left, height - thick), (left, height), (inner, height), (inner, height - thick)]
        points = drawing.points + [(x + y * slant, y) for x, y in bar]
        return Drawing(drawing.advance, points, drawing.flags + [1] * len(bar), [*drawing.ends, len(points) - 1])
