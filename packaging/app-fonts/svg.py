"""Pictures in SVG: reads them as shapes with one color each, changes them, and turns shapes into plain contours."""

import math
import re
from collections.abc import Iterable, Iterator, Mapping, Sequence
from itertools import pairwise
from typing import Any, NamedTuple

import pyclipper
from common import Point
from fontTools.misc import etree
from fontTools.misc.transform import Identity, Transform
from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.recordingPen import RecordingPen
from fontTools.pens.transformPen import TransformPen
from fontTools.svgLib.path import parse_path
from fontTools.svgLib.path.shapes import PathBuilder
from source import Bounds

# fontTools has no type information. These names say at least which of its objects is meant.
type Element = Any
type Matrix = Any
type Contour = list[Point]

# The pictures of Fluent Emoji are drawn on a square of this size
GRID = 32
# How far a curve may be off, in units of the font
ERROR = 0.8
CURVE_STEPS = 16
# Clipper calculates with whole numbers
FINE = 64
# Fewer points don't make a shape
FEWEST_POINTS = 3
NAMED_COLORS = {"black": "000", "white": "fff"}


class Layer(NamedTuple):
    """One shape of a picture: a path of SVG, and how to draw it."""

    path: str
    color: str
    place: Matrix = Identity
    even_odd: bool = False
    line: float = 0.0
    round_ends: bool = False
    within: tuple[str, Matrix] | None = None


type Picture = list[Layer]


class Style(NamedTuple):
    """What an element of SVG takes over from the one around it."""

    fill: str = "#000"
    rule: str = "nonzero"
    stroke: str = "none"
    width: float = 1.0
    cap: str = "butt"
    opacity: float = 1.0


def number(text: str) -> float:
    """Read a number of SVG, which may have no zero before the point."""
    return float(text or 0)


def transform(text: str) -> Matrix:
    """Read the attribute transform."""
    out = Identity
    for name, values in re.findall(r"(\w+)\(([^)]*)\)", text):
        numbers = [number(value) for value in re.split(r"[\s,]+", values.strip())]
        match name, numbers:
            case "matrix", [_, _, _, _, _, _]:
                out = out.transform(numbers)
            case "translate", [x, *rest]:
                out = out.translate(x, *rest)
            case "scale", [x, *rest]:
                out = out.scale(x, *rest)
            case "rotate", [angle, *center]:
                x, y = center or (0.0, 0.0)
                out = out.translate(x, y).rotate(math.radians(angle)).translate(-x, -y)
            case _:
                message = f"unknown transform {name}"
                raise ValueError(message)
    return out


def hexadecimal(color: str, opacity: float) -> str:
    """Write a color with eight digits."""
    digits = NAMED_COLORS.get(color, color.lstrip("#"))
    if len(digits) == len("rgb"):
        digits = "".join(digit * 2 for digit in digits)
    return f"{int(digits, 16):06x}{round(opacity * 255):02x}"


class Drawing:
    """A picture in SVG."""

    def __init__(self, body: str) -> None:
        """Read it."""
        self.root = etree.fromstring(f'<svg xmlns:xlink="http://www.w3.org/1999/xlink">{body}</svg>')
        self.named = {element.get("id"): element for element in self.root.iter() if element.get("id")}
        self.layers = list(self.read(self.root, Style(), Identity, None))

    def linked(self, address: str) -> Element:
        """Find an element by its address."""
        return self.named[address.removeprefix("url(").removesuffix(")").lstrip("#")]

    def paint(self, color: str, opacity: float) -> str:
        """Return a color. A gradient becomes the middle of its colors."""
        if not color.startswith("url("):
            return hexadecimal(color, opacity)
        gradient = self.linked(color)
        while not (stops := gradient.findall("stop")):
            gradient = self.linked(gradient.get("href") or gradient.get("{http://www.w3.org/1999/xlink}href"))
        colors = [
            bytes.fromhex(hexadecimal(stop.get("stop-color", "#000"), number(stop.get("stop-opacity", "1")) * opacity))
            for stop in stops
        ]
        return bytes(round(sum(channel) / len(colors)) for channel in zip(*colors, strict=True)).hex()

    def read(self, element: Element, style: Style, place: Matrix, within: tuple[str, Matrix] | None) -> Iterator[Layer]:
        """Give the shapes in the order in which they are drawn."""
        if element.tag in {"defs", "clipPath", "filter", "linearGradient", "radialGradient"}:
            return
        get = element.get
        style = Style(
            get("fill", style.fill),
            get("fill-rule", style.rule),
            get("stroke", style.stroke),
            number(get("stroke-width", str(style.width))),
            get("stroke-linecap", style.cap),
            style.opacity * number(get("opacity", "1")) * number(get("fill-opacity", "1")),
        )
        place = place.transform(transform(get("transform", "")))
        if get("clip-path"):
            within = self.frame(get("clip-path"), place) or within
        if element.tag == "use":
            yield from self.read(self.linked(get("href")), style, place, within)
        for child in element:
            yield from self.read(child, style, place, within)
        if element.tag not in {"path", "rect", "circle", "ellipse"}:
            return
        path = path_of(element)
        if style.fill != "none":
            color = self.paint(style.fill, style.opacity)
            yield Layer(path, color, place, even_odd=style.rule == "evenodd", within=within)
        if style.stroke != "none" and style.width:
            color = self.paint(style.stroke, style.opacity)
            yield Layer(path, color, place, line=style.width, round_ends=style.cap == "round", within=within)

    def frame(self, address: str, place: Matrix) -> tuple[str, Matrix] | None:
        """Return the shape in which a part is seen, if that isn't the whole picture."""
        (shape,) = self.linked(address)
        while shape.tag == "use":
            shape = self.linked(shape.get("href"))
        path = path_of(shape)
        return None if path == f"M0 0h{GRID}v{GRID}H0z" else (path, place)


def path_of(element: Element) -> str:
    """Return a shape as a path."""
    plain = etree.Element(element.tag, {name: value for name, value in element.items() if name != "transform"})
    builder = PathBuilder()
    builder.add_path_from_element(plain)
    path: str = builder.paths[0]
    return path


def moved(picture: Iterable[Layer], place: Matrix) -> Picture:
    """Move and scale a picture."""
    return [
        layer._replace(
            place=place.transform(layer.place),
            within=layer.within and (layer.within[0], place.transform(layer.within[1])),
        )
        for layer in picture
    ]


def edges(picture: Iterable[Layer]) -> Bounds:
    """Return the edges of a picture; y goes down, so the top is the smaller number."""
    boxes = []
    for layer in picture:
        pen = BoundsPen(None)
        parse_path(layer.path, TransformPen(pen, layer.place))
        if pen.bounds:
            boxes.append(pen.bounds)
    lefts, tops, rights, bottoms = zip(*boxes, strict=True)
    return Bounds(min(lefts), max(bottoms), max(rights), min(tops))


def put(picture: Picture, left: float, top: float, wide: float) -> Picture:
    """Bring a picture to this place and width."""
    box = edges(picture)
    scale = wide / (box.right - box.left)
    return moved(picture, Transform(scale, 0, 0, scale, left - box.left * scale, top - box.top * scale))


def recolored(picture: Iterable[Layer], colors: Mapping[str, str]) -> Picture:
    """Exchange colors."""
    return [layer._replace(color=colors.get(layer.color, layer.color)) for layer in picture]


def polygons(path: str, place: Matrix) -> list[tuple[Contour, bool]]:
    """Turn a path into straight lines; tell of each contour whether it is closed."""
    pen = RecordingPen()
    parse_path(path, TransformPen(pen, place))
    out: list[tuple[Contour, bool]] = []
    for name, points in pen.value:
        if name == "moveTo":
            out.append(([points[0]], False))
        elif name == "lineTo":
            out[-1][0].append(points[0])
        elif name in {"curveTo", "qCurveTo"}:
            corners = [out[-1][0][-1], *points]
            out[-1][0].extend(curve(corners, step / CURVE_STEPS) for step in range(1, CURVE_STEPS + 1))
        elif name == "closePath":
            out[-1] = (out[-1][0], True)
    return out


def curve(corners: Sequence[Point], at: float) -> Point:
    """Return a point on a curve (de Casteljau)."""
    while len(corners) > 1:
        corners = [(a[0] + (b[0] - a[0]) * at, a[1] + (b[1] - a[1]) * at) for a, b in pairwise(corners)]
    return corners[0]


def clipped(layer: Layer) -> list[Contour]:
    """Draw a shape that a glyph can't have as it is: a line, one that is cut, or one with the other rule for holes."""
    fine = Transform(FINE, 0, 0, FINE, 0, 0).transform(layer.place)
    lines = polygons(layer.path, fine)
    if layer.line:
        scale = math.sqrt(abs(fine[0] * fine[3] - fine[1] * fine[2]))
        pen = pyclipper.PyclipperOffset(arc_tolerance=FINE * ERROR)
        for points, closed in lines:
            ends = pyclipper.ET_OPENROUND if layer.round_ends else pyclipper.ET_OPENBUTT
            joints = pyclipper.JT_ROUND if layer.round_ends else pyclipper.JT_MITER
            pen.AddPath(whole(points), joints, pyclipper.ET_CLOSEDLINE if closed else ends)
        shapes = pen.Execute(layer.line * scale / 2)
    else:
        rule = pyclipper.PFT_EVENODD if layer.even_odd else pyclipper.PFT_NONZERO
        shapes = pyclipper.SimplifyPolygons(
            [whole(points) for points, _ in lines if len(points) >= FEWEST_POINTS], rule
        )
    if layer.within and shapes:
        path, place = layer.within
        cut = pyclipper.Pyclipper()
        frame = polygons(path, Transform(FINE, 0, 0, FINE, 0, 0).transform(place))
        cut.AddPaths([whole(points) for points, _ in frame], pyclipper.PT_CLIP, closed=True)
        cut.AddPaths(shapes, pyclipper.PT_SUBJECT, closed=True)
        shapes = cut.Execute(pyclipper.CT_INTERSECTION, pyclipper.PFT_NONZERO, pyclipper.PFT_NONZERO)
    return [[(x / FINE, y / FINE) for x, y in shape] for shape in shapes]


def whole(points: Iterable[Point]) -> list[tuple[int, int]]:
    """Round points."""
    return [(round(x), round(y)) for x, y in points]
