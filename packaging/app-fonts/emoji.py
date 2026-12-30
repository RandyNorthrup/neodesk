"""The color emoji: puts the pictures of album.py into the font that stands in for Segoe UI Emoji.

build.py makes that font with its letters and signs. Here each emoji gets a picture out of plain shapes with one color
each (the tables COLR and CPAL), and an outline for programs that draw text in one color. Windows reports which groups
of characters are one picture, how wide each is, and where in the line it stands (measured/emoji).
"""

import re
import sys
from collections.abc import Iterable, Mapping
from typing import NamedTuple

import pyclipper
from album import JOINER, TONES, Album, Group
from common import OUT, Font, GlyphOutline, fields, measured, save
from dings import Place, fitted
from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.misc.transform import Transform
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.svgLib.path import parse_path
from fontTools.ttLib import TTFont
from fontTools.ttLib.tables._c_m_a_p import CmapSubtable
from icons import Shape, shape_of
from source import Source
from svg import ERROR, GRID, Contour, Layer, Picture, clipped, edges, moved, whole

FILE = "NeoDeskUIEmoji.ttf"
AS_PICTURE = 0xFE0F
TAGS = range(0xE0020, 0xE0080)
LETTERS = range(0x1F1E6, 0x1F200)
# As on Windows, the flag of a country is the two letters of its name. The letter I has lines at its ends. With these
# weights the letters cover those that Windows draws best.
LETTER_FONT, LETTER_WEIGHT = "OpenSans.ttf", 560
LETTER_WITH_LINES, WEIGHT_WITH_LINES = "NotoSansMono.ttf", 680

# Most pictures fill 28 of the 32 units of their square, which are 2020 units of the font. This is where the square is
# in the font.
UNIT = 2020 / 28
ON_LINE = Transform(UNIT, 0, 0, -UNIT, 2812 / 2 - UNIT * GRID / 2, 721 + UNIT * GRID / 2)
# Pictures with edges that are not farther from those on Windows are at their usual place, and can share their shapes
NEAR = 45
# How thick the lines of an outline are if it has to be drawn here, as in Noto Emoji
BORDER = 90
# A width in whole pixels has one byte
WIDEST = 255


def outline(layer: Layer) -> GlyphOutline:
    """Draw a shape as a glyph. Its place has to be the one in the font."""
    has_holes = len(re.findall("[Mm]", layer.path)) > 1
    if layer.line or layer.within or (layer.even_odd and has_holes):
        return polygon_glyph(clipped(layer))
    pen = TTGlyphPen(None)
    parse_path(layer.path, TransformPen(Cu2QuPen(pen, ERROR), layer.place))
    return pen.glyph()


def borders(picture: Picture) -> GlyphOutline:
    """Draw the borders of the shapes that can be seen, for an emoji of which there is no outline."""
    seen: list[Contour] = []
    for layer in picture:
        shape = [whole(contour) for contour in clipped(layer)]
        pen = pyclipper.PyclipperOffset(arc_tolerance=ERROR)
        pen.AddPaths(shape, pyclipper.JT_ROUND, pyclipper.ET_CLOSEDLINE)
        border = pen.Execute(BORDER / 2)
        if seen:
            cut = pyclipper.Pyclipper()
            cut.AddPaths(seen, pyclipper.PT_SUBJECT, closed=True)
            cut.AddPaths(shape, pyclipper.PT_CLIP, closed=True)
            border += cut.Execute(pyclipper.CT_DIFFERENCE, pyclipper.PFT_NONZERO, pyclipper.PFT_NONZERO)
        seen = pyclipper.SimplifyPolygons(border, pyclipper.PFT_NONZERO)
    return polygon_glyph(seen)


def polygon_glyph(shapes: Iterable[Contour]) -> GlyphOutline:
    """Make a glyph of straight lines."""
    pen = TTGlyphPen(None)
    for first, *others in shapes:
        pen.moveTo(first)
        for point in others:
            pen.lineTo(point)
        pen.closePath()
    return pen.glyph()


def fit(picture: Picture, place: Place) -> Picture:
    """Bring a picture to where Windows has it, without changing its proportions."""
    usual = moved(picture, ON_LINE)
    box = edges(usual)
    there = (place.left, place.top - place.high, place.left + place.wide, place.top)
    if all(abs(a - b) < NEAR for a, b in zip((box.left, box.top, box.right, box.bottom), there, strict=True)):
        return usual
    box = edges(picture)
    scale = min(place.wide / (box.right - box.left), place.high / (box.bottom - box.top))
    x, y = place.left + place.wide / 2, place.top - place.high / 2
    middle, half = (box.left + box.right) / 2, (box.top + box.bottom) / 2
    return moved(picture, Transform(scale, 0, 0, -scale, x - middle * scale, y + half * scale))


class Outlines:
    """The outlines of Noto Emoji, for text in one color."""

    def __init__(self) -> None:
        """Read the font, and which characters it joins."""
        self.source = Source("NotoEmoji.ttf", {"wght": 400})
        names = {code: name for code, name in self.source.cmap.items() if code != AS_PICTURE}
        codes = {name: code for code, name in names.items()}
        self.joined: dict[Group, str] = {(code,): name for code, name in names.items()}
        for lookup in self.source.font["GSUB"].table.LookupList.Lookup:
            for table in lookup.SubTable:
                for first, ligatures in getattr(getattr(table, "ExtSubTable", table), "ligatures", {}).items():
                    for ligature in ligatures:
                        parts = [first, *ligature.Component]
                        if all(part in codes for part in parts):
                            self.joined[tuple(codes[part] for part in parts)] = ligature.LigGlyph

    def find(self, group: Group) -> str | None:
        """Return the glyph for a group. All skins have the same outline, and all persons that of the first one."""
        plain = tuple(code for code in group if code not in TONES) or group
        return next((self.joined[key] for key in (group, plain, plain[:1]) if key in self.joined), None)

    def shape(self, name: str) -> Shape:
        """Return the outline of a glyph."""
        drawing = self.source.outline(name)
        return Shape(drawing.points, drawing.flags, drawing.ends)


class Emoji(NamedTuple):
    """What Windows reports about an emoji: the place of the outline, and that of the picture."""

    plain: Place
    picture: Place


def is_flag(group: Iterable[int]) -> bool:
    """Tell whether a group is the flag of a country or a part of it."""
    return any(code in LETTERS or code in TAGS for code in group)


def read_groups() -> dict[Group, Emoji]:
    """Read which groups are emoji on Windows, and their places. They don't have the sign that asks for a picture."""
    out = {}
    lines = measured("emoji")
    next(lines)
    for line in lines:
        text, _, advance, *boxes = line.split("|")
        group = tuple(code for code in (int(part, 16) for part in text.split("-")) if code != AS_PICTURE)
        out[group] = Emoji(*(Place(*(int(edge) for edge in (*box.split(), advance))) for box in boxes))
    return out


class Maker:
    """Adds glyphs to a font."""

    def __init__(self, font: Font) -> None:
        """Take a font."""
        self.font = font
        font["glyf"].ensureDecompiled()
        self.sizes = {size: dict(line) for size, line in font["hdmx"].hdmx.items()} if "hdmx" in font else {}
        self.order: list[str] = list(font.getGlyphOrder())
        self.cmap: dict[int, str] = dict(font.getBestCmap())
        self.shapes: dict[Layer, str] = {}
        self.stacks: dict[str, list[tuple[str, int]]] = {}
        self.colors: dict[str, int] = {}

    def add(self, name: str, drawn: GlyphOutline, advance: int) -> str:
        """Add a glyph, or replace the one with this name."""
        if name not in self.font["glyf"].glyphs:
            self.order.append(name)
        self.font["glyf"].glyphs[name] = drawn
        drawn.recalcBounds(self.font["glyf"])
        self.font["hmtx"][name] = (advance, getattr(drawn, "xMin", 0))
        return name

    def shape(self, layer: Layer) -> str:
        """Add the glyph of a shape. Many pictures share the same ones."""
        plain = layer._replace(color="", place=Transform(*(round(number, 4) for number in layer.place)))
        if plain not in self.shapes:
            self.shapes[plain] = self.add(f"shape{len(self.shapes)}", outline(layer), 0)
        return self.shapes[plain]

    def paint(self, name: str, picture: Picture) -> None:
        """Give a glyph its picture."""
        self.stacks[name] = [
            (self.shape(layer), self.colors.setdefault(layer.color, len(self.colors))) for layer in picture
        ]

    def finish(self, groups: Mapping[Group, str]) -> None:
        """Write the tables."""
        font, glyf = self.font, self.font["glyf"]
        font.setGlyphOrder(self.order)
        fields(glyf, glyphOrder=self.order)
        font["COLR"] = buildCOLR({name: stack for name, stack in self.stacks.items() if stack}, version=0)
        font["CPAL"] = buildCPAL([[tuple(part / 255 for part in bytes.fromhex(color)) for color in self.colors]])
        self.list_characters([group[0] for group in groups if len(group) == 1])
        addOpenTypeFeaturesFromString(font, joining(self.cmap, groups), tables=["GSUB"])
        widths, em = font["hmtx"], font["head"].unitsPerEm
        for size, line in self.sizes.items():
            for name in self.order:
                line.setdefault(name, min(WIDEST, int(widths[name][0] * size / em + 0.5)))
        if self.sizes:
            fields(font["hdmx"], hdmx=self.sizes)
        widest, farthest = max(widths[name][0] for name in self.order), font["head"].xMax
        font["maxp"].recalc(font)
        fields(font["head"], xMax=max(font["head"].xMax, farthest))
        fields(font["hhea"], advanceWidthMax=widest)
        fields(font["OS/2"], usMaxContext=max(map(len, groups)), usLastCharIndex=0xFFFF)
        font["OS/2"].recalcUnicodeRanges(font)

    def list_characters(self, emoji: Iterable[int]) -> None:
        """Write the list of characters. An emoji followed by the sign that asks for a picture is the same emoji."""
        tables = []
        for kind, encoding, codes in ((4, 1, range(0x10000)), (12, 10, range(0x110000))):
            table = CmapSubtable.newSubtable(kind)
            chosen = {code: name for code, name in self.cmap.items() if code in codes}
            tables.append(fields(table, platformID=3, platEncID=encoding, language=0, cmap=chosen))
        variants = CmapSubtable.newSubtable(14)
        asked = {AS_PICTURE: [(code, None) for code in sorted(emoji)]}
        tables.append(fields(variants, platformID=0, platEncID=5, language=0, cmap={}, uvsDict=asked))
        fields(self.font["cmap"], tables=tables)


def joining(cmap: Mapping[int, str], groups: Mapping[Group, str]) -> str:
    """Write the feature that joins groups: first without the sign that asks for a picture, then to one glyph."""
    sign = cmap[AS_PICTURE]
    alone = sorted({code for group in groups for code in group} - {JOINER})
    without = [f"sub {cmap[code]} {sign} by {cmap[code]};" for code in alone if code in cmap]
    joined = [f"sub {' '.join(cmap[code] for code in group)} by {name};" for group, name in groups.items() if group[1:]]
    lookups = "\n".join(
        f"lookup {name} {{\n{'\n'.join(lines)}\n}} {name};" for name, lines in (("signs", without), ("groups", joined))
    )
    return f"languagesystem DFLT dflt;\nlanguagesystem latn dflt;\nfeature ccmp {{\n{lookups}\n}} ccmp;\n"


def main() -> None:
    """Add the emoji to the font that build.py has made."""
    font = TTFont(OUT / FILE)
    fields(font, recalcBBoxes=False)
    maker, album, outlines = Maker(font), Album(), Outlines()
    names: dict[Group, str] = {}
    plain: dict[tuple[str, Place], str] = {}
    groups = read_groups()
    for group, there in groups.items():
        if is_flag(group):
            continue
        picture = album.picture(group)
        if picture is None:
            sys.exit(f"no picture for {'-'.join(f'{code:X}' for code in group)}")
        drawing = outlines.find(group)
        key = (drawing or str(group), there.plain)
        if key not in plain:
            drawn = fitted(outlines.shape(drawing), there.plain) if drawing else borders(fit(picture, there.plain))
            plain[key] = maker.add(f"plain{len(plain)}", drawn, there.plain.advance)
        names[group] = maker.add(f"emoji{len(names)}", reference(plain[key]), there.plain.advance)
        maker.paint(names[group], fit(picture, there.picture))
    letters = Source(LETTER_FONT, {"wght": LETTER_WEIGHT})
    with_lines = Source(LETTER_WITH_LINES, {"wght": WEIGHT_WITH_LINES})
    for number, code in enumerate(LETTERS):
        letter = chr(ord("A") + number)
        place = groups[code,].plain
        drawn = fitted(shape_of(with_lines if letter == "I" else letters, ord(letter)), place)
        maker.cmap[code] = maker.add(f"flag{letter}", drawn, place.advance)
    for code in (*TAGS, JOINER, AS_PICTURE):
        maker.cmap[code] = maker.add(f"nothing{code:X}", reference(None), 0)
    maker.cmap |= {group[0]: name for group, name in names.items() if len(group) == 1}
    maker.finish(names)
    # Linux apps have emoji of their own, and don't look into this folder
    target = OUT / "wine" / FILE
    target.parent.mkdir(exist_ok=True)
    save(font, target)
    (OUT / FILE).unlink()
    size = target.stat().st_size // 1024
    print(f"{FILE}: {len(names)} emoji of {len(maker.shapes)} shapes in {len(maker.colors)} colors, {size} KB")


def reference(name: str | None) -> GlyphOutline:
    """Return a glyph that is the same as another one."""
    pen = TTGlyphPen({name: None} if name else None)
    if name:
        pen.addComponent(name, (1, 0, 0, 1, 0, 0))
    return pen.glyph()


if __name__ == "__main__":
    main()
