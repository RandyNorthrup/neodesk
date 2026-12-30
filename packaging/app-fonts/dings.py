"""The picture fonts of Windows.

Wingdings 1 to 3 and Webdings are made from free Unicode symbol fonts, the two icon fonts from Fluent UI System Icons.
Each picture gets the place, size, and width that GDI reports (measured/pictures). Its shape comes from the free font.
"""

import json
import sys
from collections.abc import Callable
from functools import partial
from typing import NamedTuple

from common import (
    ENGLISH,
    FONTS,
    HEAD,
    HERE,
    OUT,
    PANOSE,
    SYMBOL_TABLE,
    VERSION,
    Builder,
    GlyphOutline,
    fields,
    glyph,
    measured,
    save,
)
from fontTools.fontBuilder import FontBuilder
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont
from icons import Icons, Shape, character
from sizes import write_sizes
from source import bounds
from target import Target, write_numbers

# Characters of a symbol font are here, and in the subtable for symbols
PRIVATE = 0xF000
UNICODE_TABLE = (3, 1)
SPACE = 0x20
# How much more a picture is stretched in one direction than in the other, to fill its place
MOST_STRETCH = 1.15
NOTO = "Shapes from the Noto fonts, Copyright 2022 The Noto Project Authors"
FLUENT = "Shapes from Fluent UI System Icons, Copyright (c) 2020 Microsoft Corporation, and from the Noto fonts"
OFL = "SIL Open Font License 1.1"
# Names up to here are in a static font, too
STATIC_NAMES = 16


class Place(NamedTuple):
    """Left and upper edge of a picture, width, height, and the advance."""

    left: int
    top: int
    wide: int
    high: int
    advance: int


class PictureFont(NamedTuple):
    """A font to make, and the Windows font that it stands in for."""

    win: str
    family: str
    credit: str
    license: str
    file: str
    symbol: bool = False


DINGS = (
    PictureFont("Wingdings", "Wingdings", NOTO, OFL, "wingding", symbol=True),
    PictureFont("Wingdings 2", "NeoDesk Dings Two", NOTO, OFL, "NeoDeskDingsTwo", symbol=True),
    PictureFont("Wingdings 3", "NeoDesk Dings Three", NOTO, OFL, "NeoDeskDingsThree", symbol=True),
    PictureFont("Webdings", "Webdings", NOTO, OFL, "webdings", symbol=True),
)
ICONS = (
    PictureFont("Segoe MDL2 Assets", "NeoDesk Icons", FLUENT, f"MIT License; {OFL}", "NeoDeskIcons"),
    PictureFont("Segoe Fluent Icons", "NeoDesk Fluent Icons", FLUENT, f"MIT License; {OFL}", "NeoDeskFluentIcons"),
)


def read_places() -> dict[str, dict[int, Place]]:
    """Read the places of all pictures by font."""
    places = {}
    for line in measured("pictures"):
        font, _, _, _, pictures = line.split("|")
        pairs = (picture.split(":") for picture in pictures.split())
        places[font] = {int(code, 16): Place(*map(int, place.split(","))) for code, place in pairs}
    return places


def fitted(shape: Shape | None, place: Place) -> GlyphOutline:
    """Bring a picture to its place. It fills it if it nearly has its proportions, else it keeps its own."""
    if not shape or not shape.points or place.wide <= 1 or place.high <= 1:
        return glyph([], [], [])
    box = bounds(shape.points)
    wider = place.wide / max(box.right - box.left, 1e-6)
    higher = place.high / max(box.top - box.bottom, 1e-6)
    scale = min(wider, higher)
    wider, higher = min(wider, scale * MOST_STRETCH), min(higher, scale * MOST_STRETCH)
    x, y = place.left + place.wide / 2, place.top - place.high / 2
    middle, half = (box.left + box.right) / 2, (box.bottom + box.top) / 2
    points = [(x + (a - middle) * wider, y + (b - half) * higher) for a, b in shape.points]
    return glyph(points, [flag & 1 for flag in shape.flags], shape.ends)


def make(font: PictureFont, places: dict[int, Place], draw: Callable[[int], Shape | None]) -> list[int]:
    """Make a font; return the characters for which there is no picture."""
    target = Target(font.win, 400, 0)
    outline, advance = target.absent_glyph(1)
    order, glyphs, advances, cmap = [".notdef"], {".notdef": outline}, {".notdef": advance}, {}
    missing = []
    for code, place in sorted(places.items()):
        shape = draw(code)
        if shape is None and place.wide > 1:
            missing.append(code)
            continue
        listed = PRIVATE + code if font.symbol else code
        name = f"u{listed:04X}"
        order.append(name)
        glyphs[name], advances[name], cmap[listed] = fitted(shape, place), place.advance, name
    builder = FontBuilder(target.em, isTTF=True)
    builder.updateHead(**HEAD)
    builder.setupGlyphOrder(order)
    builder.setupCharacterMap(cmap)
    builder.setupGlyf(glyphs)
    lefts = {name: getattr(drawn, "xMin", 0) for name, drawn in glyphs.items()}
    builder.setupHorizontalMetrics({name: (advances[name], lefts[name]) for name in order})
    builder.setupHorizontalHeader(ascent=target.mac[0], descent=target.mac[1])
    describe(builder, font, target)
    write_sizes(builder.font, target)
    if font.symbol:
        use_symbol_table(builder)
    path = OUT / f"{font.file}.ttf"
    save(builder.font, path)
    lost = " ".join(f"{code:X}" for code in missing[:60])
    print(f"{path.stem}: {len(cmap)} characters, {len(missing)} missing: {lost}; {path.stat().st_size // 1024} KB")
    return missing


def describe(builder: Builder, font: PictureFont, target: Target) -> None:
    """Write the names and measures."""
    short = font.family.replace(" ", "")
    names = {
        0: font.credit,
        1: font.family,
        2: "Regular",
        3: f"NeoDesk;{short}",
        4: font.family,
        5: f"Version {VERSION}",
        6: short,
        13: font.license,
    }
    builder.setupNameTable({}, mac=False)
    for number, name in names.items():
        builder.font["name"].setName(name, number, *ENGLISH)
    builder.setupOS2(
        version=4,
        usWeightClass=400,
        usWidthClass=5,
        fsType=0,
        xAvgCharWidth=target.average,
        sTypoAscender=target.typo[0],
        sTypoDescender=target.typo[1],
        sTypoLineGap=target.typo[2],
        usWinAscent=target.win[0],
        usWinDescent=target.win[1],
        yStrikeoutSize=target.strike[0],
        yStrikeoutPosition=target.strike[1],
        achVendID="NEOD",
        ulCodePageRange1=0x80000000 if font.symbol else target.character_sets[0],
        ulCodePageRange2=0,
        usDefaultChar=0,
        usBreakChar=SPACE,
        usMaxContext=1,
    )
    codes = builder.font.getBestCmap()
    fields(builder.font["OS/2"].panose, **dict(zip(PANOSE, target.panose, strict=True)))
    fields(builder.font["OS/2"], usFirstCharIndex=min(codes), usLastCharIndex=max(codes))
    builder.setupPost(keepGlyphNames=False, underlinePosition=target.under[1], underlineThickness=target.under[0])
    write_numbers(builder.font, target, 1)


def use_symbol_table(builder: Builder) -> None:
    """List the characters as those of a symbol font."""
    tables = builder.font["cmap"].tables
    for table in tables:
        if (table.platformID, table.platEncID) == UNICODE_TABLE:
            fields(table, platEncID=SYMBOL_TABLE)
    fields(builder.font["cmap"], tables=[table for table in tables if table.platformID == UNICODE_TABLE[0]])


def emoji() -> None:
    """Make Noto Emoji at its normal weight under another name. Only Wine gets it: Linux apps have color emoji."""
    font = instantiateVariableFont(TTFont(FONTS / "NotoEmoji.ttf"), {"wght": 400})
    del font["STAT"]
    names = font["name"]
    fields(names, names=[name for name in names.names if name.nameID < STATIC_NAMES])
    ours = {1: "NeoDesk Emoji", 2: "Regular", 3: "NeoDesk Emoji 1.0", 4: "NeoDesk Emoji", 6: "NeoDeskEmoji"}
    for number, name in ours.items():
        names.setName(name, number, *ENGLISH)
    folder = OUT / "wine"
    folder.mkdir(parents=True, exist_ok=True)
    save(font, folder / "NeoDeskEmoji.ttf")
    print(f"NeoDeskEmoji: {len(font.getBestCmap())} characters")


def ding(codes: dict[int, int], code: int) -> Shape | None:
    """Draw a character of Wingdings: the Unicode character that it stands for."""
    return character(codes[code]) if codes.get(code, SPACE) != SPACE else None


def icon(icons: Icons, font: str, code: int) -> Shape | None:
    """Draw an icon."""
    name = icons.name(font, code)
    return icons.shape(name) if name else None


def main() -> None:
    """Make all picture fonts. It fails if an icon that Microsoft documents has no picture."""
    emoji()
    places = read_places()
    lists = json.loads((HERE / "map" / "dings.json").read_bytes())
    for font in DINGS:
        codes = {int(code): characters[0] for code, (characters, *_) in lists[font.win].items() if characters}
        make(font, places[font.win], partial(ding, codes))
    icons = Icons()
    lost = []
    for font in ICONS:
        names = icons.names[font.win]
        missing = make(font, places[font.win], partial(icon, icons, font.win))
        lost += [f"{font.win} {code:X}: no picture for {names[code]}" for code in missing if code in names]
    print(*lost, f"{len(lost)} documented icons without a picture", sep="\n")
    sys.exit(bool(lost))


if __name__ == "__main__":
    main()
