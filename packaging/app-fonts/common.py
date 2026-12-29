"""What the font scripts share: folders, the version, the measurements, and helpers for fontTools."""

import lzma
import os
from collections.abc import Iterator, Sequence
from pathlib import Path
from typing import Any

from fontTools.ttLib import newTable
from fontTools.ttLib.tables._g_l_y_f import Glyph, GlyphCoordinates
from fontTools.ttLib.tables.ttProgram import Program

# fontTools has no type information. These names say at least which of its objects is meant.
type Font = Any
type Table = Any
type GlyphOutline = Any
type Builder = Any

type Point = tuple[float, float]

HERE = Path(__file__).resolve().parent
# Where to read the free fonts from and where to put the new ones
FONTS = Path(os.environ.get("FONT_SOURCES", HERE / "fonts"))
OUT = Path(os.environ.get("FONT_OUT", HERE / "out"))

# If two files have the same font, Windows and Wine take the newer one: this has to be higher than that of the fonts
# which NeoDesk had up to 0.2.12 (at most 3.0).
VERSION = "4.000"
HEAD = {"fontRevision": float(VERSION), "created": 3850000000, "modified": 3850000000}
# Platform, encoding, and language of the names: Windows, Unicode, US English
ENGLISH = (3, 1, 0x409)

# The TeX Gyre fonts name their license only in the files that come with them
GUST = {13: "GUST Font License 1.0", 14: "https://www.gust.org.pl/fonts/licenses/GUST-FONT-LICENSE.txt"}

PANOSE = (
    "bFamilyType",
    "bSerifStyle",
    "bWeight",
    "bProportion",
    "bContrast",
    "bStrokeVariation",
    "bArmStyle",
    "bLetterForm",
    "bMidline",
    "bXHeight",
)


def measured(name: str) -> Iterator[str]:
    """Read the lines of a list in the folder measured."""
    with lzma.open(HERE / "measured" / f"{name}.txt.xz", "rt", encoding="utf-8", newline="\n") as lines:
        for line in lines:
            yield line.rstrip("\n")


def save(font: Font, path: Path) -> None:
    """Write a finished font. It has a fixed date, so that the same sources always give the same file."""
    fields(font, recalcTimestamp=False)
    fields(font["head"], modified=HEAD["modified"])
    font.save(path)


def notice(names: Table, number: int) -> str:
    """Return the copyright (0), license (13), or license address (14) of a free font."""
    said = names.getDebugName(number)
    if not said and "TeX Gyre" in str(names.getDebugName(0)):
        said = GUST.get(number, "")
    return str(said or "").strip()


def fields(table: Table, **values: object) -> Table:
    """Set fields of an OpenType table. Their names are those of the specification."""
    for name, value in values.items():
        setattr(table, name, value)
    return table


def glyph(points: Sequence[Point], flags: Sequence[int], ends: Sequence[int]) -> GlyphOutline:
    """Make a glyph with this outline and without instructions. It is empty if there are no points."""
    new = Glyph()
    if not points:
        return fields(new, numberOfContours=0)
    program = Program()
    program.fromBytecode(b"")
    return fields(
        new,
        numberOfContours=len(ends),
        endPtsOfContours=list(ends),
        flags=bytearray(flags),
        coordinates=GlyphCoordinates([(round(x), round(y)) for x, y in points]),
        program=program,
    )


def line_heights(heights: Sequence[tuple[int, int]]) -> Table:
    """Make the table with the part of a line above and below the base line for each size from 1 pixel."""
    return fields(
        newTable("VDMX"),
        version=1,
        numRatios=1,
        numRecs=1,
        ratRanges=[{"bCharSet": 1, "xRatio": 0, "yStartRatio": 0, "yEndRatio": 0, "groupIndex": 0}],
        groups=[{size: (up, -down) for size, (up, down) in enumerate(heights, 1)}],
    )
