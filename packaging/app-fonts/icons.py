"""Pictures for the two icon fonts of Windows, from Fluent UI System Icons."""

import json
import math
import re
from collections.abc import Callable, Iterator, Sequence
from functools import cache
from typing import NamedTuple

from common import FONTS, HERE, Point
from source import Source, bounds

# The size of the drawings to take, if there are several
SIZE = 20
SPEC = re.compile(r"([a-z0-9_]+)(\+f)?([~^|]?)")
WORDS = re.compile(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+|\d+")
BARS = ("ZeroBars", "OneBar", "TwoBars", "ThreeBars", "FourBars")
# Names that differ only by a number or a word, and have the same picture
ALIKE = (
    (r"(Mob|Vertical)?BatteryCharging\d+|(Mob)?BatteryUnknownCharging", "battery_charge"),
    (r"(Mob)?BatterySaver\d+", "battery_saver"),
    (r"(Mob|Vertical)?BatteryUnknown", "battery_warning"),
    (r"WifiError\d", "wifi_off"),
    (r"(Mob)?WifiWarning\d", "wifi_warning"),
    (r"(Mob)?WifiCall(Bars|\d)", "wifi_1"),
    (r"NUIFP.*", "fingerprint"),
    (r"DialShape.*", "circle"),
)

# Free fonts with pictures and letters, in the order in which they are asked
UNICODE = (
    "NotoSansSymbols2-Regular.ttf",
    "NotoSansSymbols.ttf",
    "NotoEmoji.ttf",
    "NotoSans.ttf",
    "NotoSansMath-Regular.ttf",
    "DejaVuSans.ttf",
    "NotoSansSC.ttf",
    "NotoSansKR.ttf",
)


class Shape(NamedTuple):
    """An outline in parts of the em."""

    points: list[Point]
    flags: list[int]
    ends: list[int]


@cache
def source(path: str) -> Source:
    """Open a free font once."""
    return Source(path)


def shape_of(font: Source, code: int) -> Shape:
    """Return the outline of a character that the font has."""
    drawing = font.character(code)
    return Shape([(x / font.em, y / font.em) for x, y in drawing.points], drawing.flags, drawing.ends)


def character(code: int) -> Shape | None:
    """Return the outline of a Unicode character from the first font that has one."""
    shapes = (shape_of(source(path), code) for path in UNICODE if code in source(path).cmap)
    return next((shape for shape in shapes if shape.points), None)


def text(string: str) -> Shape | None:
    """Set a text in Noto Sans, or in the first font that has the character."""
    out, at = Shape([], [], []), 0.0
    for letter in string:
        fonts = (source(path) for path in ("NotoSans.ttf", *UNICODE))
        font = next((font for font in fonts if ord(letter) in font.cmap), None)
        if font is None:
            return None
        out = joined(out, moved(shape_of(font, ord(letter)), at, 0.0))
        at += font.advance(ord(letter)) / font.em
    return out


def joined(first: Shape, second: Shape) -> Shape:
    """Put two outlines into one."""
    ends = [len(first.points) + end for end in second.ends]
    return Shape(first.points + second.points, first.flags + second.flags, first.ends + ends)


def moved(shape: Shape, right: float, up: float, scale: float = 1.0) -> Shape:
    """Scale and move an outline."""
    return shape._replace(points=[(right + x * scale, up + y * scale) for x, y in shape.points])


def backward(shape: Shape) -> Shape:
    """Let the contours run in the other direction, which they have to after they were mirrored."""
    points: list[Point] = []
    flags: list[int] = []
    start = 0
    for end in shape.ends:
        points += reversed(shape.points[start : end + 1])
        flags += reversed(shape.flags[start : end + 1])
        start = end + 1
    return Shape(points, flags, shape.ends)


def mirror(shape: Shape) -> Shape:
    """Exchange left and right."""
    return backward(shape._replace(points=[(-x, y) for x, y in shape.points]))


def flip(shape: Shape) -> Shape:
    """Exchange top and bottom."""
    return backward(shape._replace(points=[(x, -y) for x, y in shape.points]))


def turn(shape: Shape) -> Shape:
    """Turn a picture to the left."""
    return shape._replace(points=[(-y, x) for x, y in shape.points])


CHANGES: dict[str, Callable[[Shape], Shape]] = {"~": mirror, "^": flip, "|": turn}


def badge(ring: Shape | None, label: Shape | None) -> Shape | None:
    """Put a short text into a ring."""
    if not ring or not label:
        return None
    outer, inner = bounds(ring.points), bounds(label.points)
    scale = 0.42 * (outer.right - outer.left) / max(inner.right - inner.left, inner.top - inner.bottom)
    x, y = (outer.left + outer.right) / 2, (outer.bottom + outer.top) / 2
    middle, half = (inner.left + inner.right) / 2, (inner.bottom + inner.top) / 2
    return joined(
        ring, label._replace(points=[(x + (a - middle) * scale, y + (b - half) * scale) for a, b in label.points])
    )


def circle(radius: float) -> Shape:
    """Draw a circle of curves around 0."""
    curves = 24
    outside = 1 / math.cos(math.pi / curves)
    points, flags = [], []
    for i in range(2 * curves):
        far = radius * (outside if i % 2 else 1)
        points.append((far * math.sin(i * math.pi / curves), far * math.cos(i * math.pi / curves)))
        flags.append(1 - i % 2)
    return Shape(points, flags, [2 * curves - 1])


def dial(angle: float) -> Shape:
    """Draw a dial whose hand points there."""
    radius, thin = 0.5, 0.05
    ring, hole = circle(radius), circle(radius - thin)
    # the hole runs in the other direction, from the same first point
    hole = Shape(hole.points[:1] + hole.points[:0:-1], hole.flags[:1] + hole.flags[:0:-1], hole.ends)
    sine, cosine = math.sin(angle), math.cos(angle)
    hand = [(-thin * 0.6, 0.18), (-thin * 0.6, radius - thin), (thin * 0.6, radius - thin), (thin * 0.6, 0.18)]
    turned = [(x * cosine + y * sine, y * cosine - x * sine) for x, y in hand]
    return joined(joined(ring, hole), Shape(turned, [1] * len(turned), [len(turned) - 1]))


def family(name: str) -> str | None:
    """Find the picture for names that differ only by a number."""
    upright = "|" if name.startswith("Vertical") else ""
    if battery := re.fullmatch(r"(Mob|Vertical|Band)?Battery(\d+)", name):
        level = int(battery[2]) if battery[1] != "Band" else round(int(battery[2]) * 10 / 6)
        return f"battery_{level}{upright}"
    if signal := re.fullmatch(r"(?:SignalBars|MobSignal|SignalBarsVPN|SignalBarsVPNRoaming)(\d)", name):
        return f"cellular_data_{6 - int(signal[1])}"
    if name in BARS:
        return f"cellular_data_{5 - BARS.index(name)}"
    if wifi := re.fullmatch(r"(?:Mob)?Wifi(?:VPN)?(\d)", name):
        return f"wifi_{max(1, 5 - min(int(wifi[1]), 4))}"
    picture = next((picture for pattern, picture in ALIKE if re.fullmatch(pattern, name)), None)
    return picture and picture + upright


def map_lines(name: str) -> Iterator[str]:
    """Read the lines of a list in the folder map."""
    with (HERE / "map" / name).open(encoding="utf-8") as lines:
        yield from (line.rstrip("\n") for line in lines if line.strip())


class Icons:
    """The icons of Windows by their documented names."""

    def __init__(self) -> None:
        """Read the lists of names."""
        # by name and kind: for each size the font and the character
        self.free: dict[tuple[str, str], dict[int, tuple[str, int]]] = {}
        for font in ("Regular", "Filled"):
            for name, code in json.loads((FONTS / f"FluentSystemIcons-{font}.json").read_bytes()).items():
                if parts := re.fullmatch(r"ic_fluent_(.+)_(\d+)_(regular|filled)", name):
                    self.free.setdefault((parts[1], parts[3]), {})[int(parts[2])] = (font, code)
        self.names: dict[str, dict[int, str]] = {"Segoe MDL2 Assets": {}, "Segoe Fluent Icons": {}}
        for line in map_lines("names.txt"):
            code, *both = line.split("|")
            for names, name in zip(self.names.values(), both, strict=True):
                if name:
                    names[int(code, 16)] = name
        self.map = dict(line.split(" ", 1) for line in map_lines("iconmap.txt"))
        # The first icon range, which apps for Windows 8 use: the names of the Symbol enumeration
        self.old: dict[int, str] = {}
        for line in map_lines("old.txt"):
            start, *row = line.split()
            self.old.update({int(start, 16) + i: name for i, name in enumerate(row) if name != "-"})

    def name(self, font: str, code: int) -> str | None:
        """Return the name of an icon in one of the fonts, or else in the other one or in the first range."""
        others = (names for other, names in self.names.items() if other != font)
        lists = (self.names[font], *others, self.old)
        return next((names[code] for names in lists if code in names), None)

    def fluent(self, name: str, *, filled: bool = False) -> Shape | None:
        """Return a drawing of Fluent UI System Icons, in the other kind if there is none in this one."""
        for kind in ("filled", "regular") if filled else ("regular", "filled"):
            sizes = self.free.get((name, kind))
            if sizes:
                font, code = sizes[min(sizes, key=lambda size: (abs(size - SIZE), size))]
                if code in source(f"FluentSystemIcons-{font}.ttf").cmap:
                    return shape_of(source(f"FluentSystemIcons-{font}.ttf"), code)
        return None

    def shape(self, name: str) -> Shape | None:
        """Find the picture for a name of Windows."""
        spec = self.map.get(name) or family(name)
        if spec:
            return self.drawn(spec)
        if number := re.fullmatch(r"Dial(\d+)", name):
            return dial(int(number[1]) * math.pi / 8 - math.pi / 16)
        if finishing := re.fullmatch(r"(Stapling|HolePunch)(Portrait|Landscape|Off)(\w*)", name):
            return self.finishing(*finishing.groups())
        words = [word.lower() for word in WORDS.findall(name)]
        filled = len(words) > 1 and words[-1] in {"solid", "fill", "filled", "full"}
        found = self.fluent("_".join(words[:-1] if filled else words), filled=filled)
        if not found and name.endswith("Mirrored"):
            original = self.shape(name.removesuffix("Mirrored"))
            return original and mirror(original)
        return found

    def drawn(self, spec: str) -> Shape | None:
        """Draw what the list iconmap.txt says: a text, or several choices, of which the first that there is counts."""
        choices = [spec] if spec.startswith(("%", "@")) else spec.split("/")
        return next((shape for shape in map(self.choice, choices) if shape), None)

    def choice(self, name: str) -> Shape | None:
        """Draw one choice: %text, @text in a ring, or the name of a drawing.

        A name can have +f for the filled drawing and then ~ (mirrored), ^ (upside down), or | (turned).
        """
        if name.startswith("%"):
            return text(name[1:])
        if name.startswith("@"):
            return badge(self.fluent("circle"), text(name[1:]))
        parts = SPEC.fullmatch(name)
        found = self.fluent(parts[1], filled=bool(parts[2])) if parts else None
        change = CHANGES.get(parts[3]) if parts else None
        return change(found) if found and change else found

    def finishing(self, kind: str, page: str, where: str) -> Shape | None:
        """Draw a sheet of paper with staples or holes."""
        sheet = self.fluent("document" if page != "Landscape" else "document_landscape")
        if page == "Off" or not sheet:
            return sheet
        wide = bounds(sheet.points).right - bounds(sheet.points).left
        long, thin = 0.16 * wide, 0.055 * wide
        for x, y, upright in spots(sheet.points, kind, where):
            a, b = (thin / 2, long / 2) if upright else (long / 2, thin / 2)
            if kind == "HolePunch":
                a = b = thin
            corners = [(x - a, y - b), (x - a, y + b), (x + a, y + b), (x + a, y - b)]
            sheet = joined(sheet, Shape(corners, [1] * len(corners), [len(corners) - 1]))
        return sheet


def spots(sheet: Sequence[Point], kind: str, where: str) -> list[tuple[float, float, bool]]:
    """Return where staples or holes go on a sheet, and which of them stand upright."""
    box = bounds(sheet)
    wide, high = box.right - box.left, box.top - box.bottom
    inset = 0.17 * wide
    sides = [side for side in ("Left", "Right", "Top", "Bottom") if side in where]
    if "BookBinding" in where:
        return [(box.left + wide / 2, box.bottom + high * part, True) for part in (0.3, 0.7)]
    if where.startswith("Two") or kind == "HolePunch":
        side = sides[-1]
        if side in {"Left", "Right"}:
            x = box.left + inset if side == "Left" else box.right - inset
            return [(x, box.bottom + high * part, True) for part in (0.3, 0.7)]
        y = box.top - inset if side == "Top" else box.bottom + inset
        return [(box.left + wide * part, y, False) for part in (0.3, 0.7)]
    inset *= 1.3
    x = box.left + inset if "Left" in sides else box.right - inset
    return [(x, box.top - inset if "Top" in sides else box.bottom + inset, False)]
