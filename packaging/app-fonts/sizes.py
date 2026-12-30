"""What a font says about single sizes in pixels: the heights of lines, and how wide the characters are."""

from collections.abc import Mapping

from common import Font, fields
from fontTools.ttLib import newTable
from target import Target

# The base line is at 0, and the letters have a whole number of pixels
ALWAYS = 0b1001
# The widths are those at whole letter sizes. Without this flag Windows scales the design width by the height of a line.
WHOLE_WIDTHS = 0b10000
SIZES = range(2, 255)
WIDEST = 255


def write_sizes(font: Font, target: Target) -> None:
    """Write how the font gets its line heights and widths, in the same way as the Windows font."""
    if target.lines:
        groups = [{size: (up, -down) for size, (up, down) in target.lines.items()}]
        ratio = {"bCharSet": 1, "xRatio": 0, "yStartRatio": 0, "yEndRatio": 0, "groupIndex": 0}
        table = newTable("VDMX")
        font["VDMX"] = fields(table, version=1, numRatios=1, numRecs=1, ratRanges=[ratio], groups=groups)
    fields(font["head"], flags=ALWAYS if target.scaled else ALWAYS | WHOLE_WIDTHS)
    if target.scaled:
        return
    if target.starts:
        starts = {name: target.starts.get(code, 1) for code, name in font.getBestCmap().items()}
        font["LTSH"] = fields(newTable("LTSH"), yPels={name: starts.get(name, 1) for name in font.getGlyphOrder()})
    records = widths(font, target)
    if records:
        font["hdmx"] = fields(newTable("hdmx"), hdmx=records)


def widths(font: Font, target: Target) -> Mapping[int, Mapping[str, int]]:
    """Return the widths in whole pixels at the sizes at which rounding the design widths gives others."""
    names, records = {code: name for code, name in font.getBestCmap().items() if code in target.widths}, {}
    for size in SIZES:
        plain, want = rounded(font, size), {names[code]: width for code, width in target.at(size, names).items()}
        differs = any(plain[name] != width for name, width in want.items())
        # where only some letters have whole widths, a record gives them to all
        if size in target.whole if target.starts else differs:
            records[size] = {name: min(WIDEST, width) for name, width in (plain | want).items()}
    return records


def rounded(font: Font, size: int) -> dict[str, int]:
    """Return the widths that FreeType makes of the design widths at a size."""
    em = font["head"].unitsPerEm
    scale = ((size << 22) + em // 2) // em
    return {name: ((width * scale + 0x8000 >> 16) + 32) >> 6 for name, (width, _) in font["hmtx"].metrics.items()}
