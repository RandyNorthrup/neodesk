"""Stand-in fonts for the names Windows apps ask for.

Every font is made from a free font. What it takes over from Windows is only what GDI reports to any program: the width
of each character, line heights, the height of a few letters, the slant, underline values, and the character set flags
(measured/, by the programs in measure/). Outlines come from the free font, fitted to those widths and heights.

  build.py [name part]...      builds all fonts, or those whose name contains one of the parts, into out/
"""

import os
import sys
import traceback
from collections.abc import Mapping
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from common import ENGLISH, HEAD, OUT, PANOSE, VERSION, Builder, Font, Point, fields, glyph, line_heights, notice, save
from features import Glyphs, Origin, add_kerning, compose_feature, ligatures, marks_feature
from fit import LATIN, Fit, fit_axes, gap, grow
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.ttLib import TTFont, newTable
from source import Source
from styles import STYLES, Style
from target import Target
from ttfautohint import ttfautohint

# Characters that look the same: a font with one of them has both
SAME = {0xB5: 0x3BC, 0x3BC: 0xB5, 0x2126: 0x3A9, 0x2206: 0x394}
ALWAYS = {0x20, 0xA0, 0x25CC}
# Scripts whose letters join, change or stack need the layout tables of their own fonts. They stay with the Noto fonts
# that are linked to every font.
SHAPED = (
    range(0x0600, 0x0900),
    range(0x0900, 0x10A0),
    range(0x1200, 0x13A0),
    range(0x1680, 0x1C80),
    range(0xA4D0, 0xA500),
    range(0xA500, 0xA640),
    range(0xA6A0, 0xA700),
    range(0xA800, 0xAB00),
    range(0xABC0, 0xAC00),
    range(0xFB50, 0xFE00),
    range(0xFE70, 0xFEFF),
    range(0x10000, 0x1D000),
    range(0x3000, 0xA000),
    range(0xAC00, 0xD800),
)
CYRILLIC, DIGITS, PRINTABLE = range(0x400, 0x530), range(0x30, 0x3A), range(0x21, 0x7F)
# GDI answers which character sets a font has from flags. This is the character to look for, by the number of the flag.
CHARACTER_SETS = {
    0: 0x41,
    1: 0x159,
    2: 0x431,
    3: 0x3B1,
    4: 0x11F,
    5: 0x5D0,
    6: 0x627,
    7: 0x105,
    8: 0x1EA1,
    16: 0xE01,
    17: 0x3042,
    18: 0x4E00,
    19: 0xAC00,
    20: 0x4E00,
    21: 0xAC00,
}
SYMBOL_SET = 31
PURPOSE = "Free font with the widths and line heights that Windows apps expect"
# Fonts with a smaller em get this one
LEAST_EM, USUAL_EM = 1000, 2048
# Sizes in pixels at which programs still notice a difference of one pixel in a width
SIZES = range(6, 65)
WIDEST = 255


def is_old_style(zero: float, x: float, capital: float) -> bool:
    """Tell whether digits are of the old style: the zero is hardly higher than an x."""
    middle = 0.45
    return (zero - x) / (capital - x) < middle


def open_sources(job: Style, target: Target, em: int) -> tuple[list[Fit], list[str]]:
    """Open the free fonts of a style; with a description of each."""
    fits: list[Fit] = []
    said = []
    for free in job.sources:
        axes = dict(free.axes) if free.keep else fit_axes(free.path, target, free.axes, target.upright * target.em)
        source = Source(free.path, axes)
        source.cmap.update(
            {code: source.cmap[twin] for code, twin in SAME.items() if code not in source.cmap and twin in source.cmap}
        )
        source.swap("locl", CYRILLIC, "RUS ")
        zero, capital = source.box("0"), source.box("H")
        if not fits and zero and capital:
            wanted = is_old_style(target.top("0"), target.top("x"), target.top("H")) and not job.lining
            if wanted != is_old_style(zero.top, source.height("x"), capital.top):
                source.swap("onum" if wanted else "lnum", DIGITS)
        fit = Fit(source, target, em, keep=free.keep)
        if not fits and job.serif_i:
            source.widen_i(target.box["I"][2] * (em / target.em) / fit.wide / 2, leans=bool(target.angle))
        fits.append(fit)
        said.append(f"{Path(free.path).name}{axes or ''}{' as it is' if free.keep else ''}")
    return fits, said


def add_glyph(glyphs: Glyphs, fit: Fit, code: int, width: float | None) -> str:
    """Draw a character of a free font with this width; return the name of the glyph."""
    name = f"uni{code:04X}"
    drawing = fit.source.character(code)
    scale, shift, advance = fit.place(code, width)
    vertical = fit.vertical(code)

    def move(point: Point) -> Point:
        """Bring a point of the free font to its place in the new one."""
        return point[0] * scale + shift + fit.shear * vertical(point[1]), vertical(point[1])

    wider, higher = fit.thicken(code, scale)
    if higher > 0:
        higher = min(higher, 0.25 * gap(drawing.points, drawing.ends) * fit.high)
    moved = [move(point) for point in drawing.points]
    placed = grow(moved, drawing.ends, (wider, higher))
    if moved and higher:
        placed = same_height(moved, placed, higher)
    glyphs.outlines[name] = glyph(placed, drawing.flags, drawing.ends)
    glyphs.advances[name] = round(advance)
    glyphs.origins[name] = Origin(fit, fit.source.cmap[code], move)
    glyphs.order.append(name)
    return name


def same_height(before: list[Point], after: list[Point], growth: float) -> list[Point]:
    """Let level strokes grow inside a letter, so that its height stays."""
    old, new = [y for _, y in before], [y for _, y in after]
    low, high, new_low, new_high = min(old), max(old), min(new), max(new)
    if new_high - new_low <= 1 or high - low <= 3 * abs(growth):
        return after
    return [(x, low + (y - new_low) * (high - low) / (new_high - new_low)) for x, y in after]


def draw(target: Target, fits: list[Fit], scale: float) -> tuple[Glyphs, list[int]]:
    """Draw all characters of a Windows font that the free fonts have; count how many each of them gave."""
    glyphs, counts = Glyphs(), [0] * len(fits)
    made: dict[tuple[int, str, int | None], str] = {}
    for code in sorted(wanted_characters(target)):
        number = next((i for i, fit in enumerate(fits) if code in fit.source.cmap), None)
        if number is None:
            continue
        width = target.widths.get(code)
        key = (number, fits[number].source.cmap[code], width)
        if key not in made:
            made[key] = add_glyph(glyphs, fits[number], code, None if width is None else width * scale)
            counts[number] += 1
        glyphs.cmap[code] = made[key]
    glyphs.outlines[".notdef"], glyphs.advances[".notdef"] = target.absent_glyph(scale)
    return glyphs, counts


def wanted_characters(target: Target) -> set[int]:
    """Return the characters of a Windows font that a font without layout tables can show."""
    return {code for code in target.widths.keys() | ALWAYS if not any(code in script for script in SHAPED)}


def set_names(font: Font, job: Style, sources: list[Font]) -> str:
    """Write the names, and the notices of every font that gave letters; return the PostScript name."""
    full = job.family if job.style == "Regular" else f"{job.family} {job.style}"
    short = full.replace(" ", "")
    copyrights, licenses, addresses = (
        "; ".join(dict.fromkeys(said for source in sources if (said := notice(source["name"], number))))
        for number in (0, 13, 14)
    )
    names = {
        0: copyrights,
        1: job.family,
        2: job.style,
        3: f"NeoDesk;{short}",
        4: full,
        5: f"Version {VERSION}",
        6: short,
        10: PURPOSE,
        13: licenses,
        14: addresses.split("; ")[0],
    }
    for number, name in names.items():
        if name:
            font["name"].setName(name, number, *ENGLISH)
    return short


def character_sets(target: Target, cmap: Mapping[int, str]) -> int:
    """Return the flags of the Windows font, without the scripts that the new font doesn't have."""
    flags = target.character_sets[0]
    for flag, code in CHARACTER_SETS.items():
        if code not in cmap:
            flags &= ~(1 << flag)
    return flags if is_symbol(target) else flags | 1


def is_symbol(target: Target) -> bool:
    """Tell whether Windows reports a font of symbols."""
    return bool(target.character_sets and target.character_sets[0] >> SYMBOL_SET)


def assemble(job: Style, target: Target, glyphs: Glyphs, em: int) -> Builder:
    """Make a font of the glyphs, with the measures of the Windows font."""
    scale = em / target.em
    font = TTFont(sfntVersion="\0\1\0\0")
    font.setGlyphOrder(glyphs.order)
    builder = fields(FontBuilder(font=font), unitsPerEm=em, isTTF=True)
    bold, italic = job.style.startswith("Bold"), job.style.endswith("Italic")
    builder.setupHead(unitsPerEm=em, **HEAD, macStyle=bold | italic << 1, flags=0b11001)
    builder.setupCharacterMap(glyphs.cmap)
    builder.setupGlyf(glyphs.outlines)
    lefts = {name: getattr(outline, "xMin", 0) for name, outline in glyphs.outlines.items()}
    builder.setupHorizontalMetrics({name: (glyphs.advances[name], lefts[name]) for name in glyphs.order})
    builder.setupHorizontalHeader(ascent=round(target.mac[0] * scale), descent=round(target.mac[1] * scale), lineGap=0)
    builder.setupNameTable({}, mac=False)
    builder.setupOS2(
        version=4,
        usWeightClass=min(max(target.weight, 1), 999),
        usWidthClass=job.width_class,
        fsType=0,
        xAvgCharWidth=round(target.average * scale),
        sTypoAscender=round(target.typo[0] * scale),
        sTypoDescender=round(target.typo[1] * scale),
        sTypoLineGap=round(target.typo[2] * scale),
        usWinAscent=round(target.win[0] * scale),
        usWinDescent=round(target.win[1] * scale),
        yStrikeoutSize=round(target.strike[0] * scale),
        yStrikeoutPosition=round(target.strike[1] * scale),
        sxHeight=round(target.top("x") * scale),
        sCapHeight=round(target.top("H") * scale),
        fsSelection=(italic | bold << 5) or 0x40,
        achVendID="NEOD",
        ulCodePageRange1=target.character_sets[0],
        ulCodePageRange2=target.character_sets[1],
        usDefaultChar=0,
        usBreakChar=0x20,
        usMaxContext=2,
    )
    fields(font["OS/2"].panose, **dict(zip(PANOSE, target.panose, strict=True)))
    font["OS/2"].recalcUnicodeRanges(font)
    fields(font["OS/2"], ulCodePageRange1=character_sets(target, glyphs.cmap))
    widths = {glyphs.advances[glyphs.cmap[code]] for code in PRINTABLE if code in glyphs.cmap}
    builder.setupPost(
        keepGlyphNames=False,
        italicAngle=target.angle,
        underlinePosition=round(target.under[1] * scale),
        underlineThickness=round(target.under[0] * scale),
        isFixedPitch=int(len(widths) == 1),
    )
    builder.setupMaxp()
    return builder


def build(job: Style) -> str:
    """Build a font; return a line about it."""
    target = Target(*job.win)
    em = target.em if target.em >= LEAST_EM else USUAL_EM
    scale = em / target.em
    fits, said = open_sources(job, target, em)
    glyphs, counts = draw(target, fits, scale)
    font = assemble(job, target, glyphs, em).font
    gave = [fit.source.font for fit, count in zip(fits, counts, strict=True) if count]
    short = set_names(font, job, gave)
    marks = marks_feature(glyphs)
    if marks:
        addOpenTypeFeaturesFromString(font, marks, tables=["GPOS", "GDEF"])
    composed = compose_feature(glyphs.cmap, ligatures(target, glyphs.cmap))
    if composed:
        addOpenTypeFeaturesFromString(font, composed, tables=["GSUB"])
    add_kerning(font, target, glyphs.cmap, scale)
    path = OUT / f"{job.file or short}.ttf"
    save(font, path)
    finish(path, target, scale)
    sources = ", ".join(f"{count} {free}" for count, free in zip(counts, said, strict=True))
    lost = wanted_characters(target) - glyphs.cmap.keys() - ALWAYS
    squeezed = [f"{letter}{part}" for letter, part in fits[0].squeezed if ord(letter) < LATIN.stop]
    return (
        f"{short:32} for {job.win[0]} {job.win[1]}{' italic' if job.win[2] else ''}: {len(glyphs.cmap)} characters "
        f"({sources}), missing {len(lost)}, width scale {fits[0].wide / fits[0].unit:.2f}, side space used "
        f"{len(squeezed)}: {' '.join(squeezed[:12])}, {path.stat().st_size // 1024} KB"
    )


def finish(path: Path, target: Target, scale: float) -> None:
    """Add the tables that belong to the finished outlines."""
    hint(path, symbol=is_symbol(target))
    font = TTFont(path)
    font["VDMX"] = line_heights(target.heights)
    font["gasp"] = fields(newTable("gasp"), version=1, gaspRange={0xFFFF: 15})
    add_sizes(font, target)
    # GDI reports the width of this box as the largest character width. It may be wider than the letters, not narrower.
    fields(font, recalcBBoxes=False)
    head = font["head"]
    fields(head, xMax=max(head.xMax, head.xMin + round(target.largest * scale)))
    save(font, path)


def add_sizes(font: Font, target: Target) -> None:
    """Add the widths in whole pixels at the sizes at which rounding the design widths gives others."""
    order, em, cmap, table = font.getGlyphOrder(), font["head"].unitsPerEm, font.getBestCmap(), {}
    drawn = {code: font["hmtx"][name][0] for code, name in cmap.items()}
    for size in SIZES:
        scale, odd = ((size << 22) + em // 2) // em, target.sizes.get(size, {})
        # what FreeType makes of the design width
        plain = {code: ((width * scale + 0x8000 >> 16) + 32) >> 6 for code, width in drawn.items()}
        want = {
            code: odd.get(code, (2 * target.widths[code] * size + target.em) // (2 * target.em))
            for code in cmap
            if code in target.widths
        }
        if any(plain[code] != width for code, width in want.items()):
            mine = {cmap[code]: width for code, width in (plain | want).items()}
            table[size] = {
                name: min(WIDEST, mine.get(name, int(font["hmtx"][name][0] * size / em + 0.5))) for name in order
            }
    if table:
        font["hdmx"] = fields(newTable("hdmx"), hdmx=table)


def hint(path: Path, *, symbol: bool) -> None:
    """Add instructions that put level strokes on whole pixels, made by ttfautohint."""
    data = ttfautohint(
        in_buffer=path.read_bytes(),
        hinting_range_min=6,
        hinting_range_max=60,
        hinting_limit=200,
        increase_x_height=0,
        default_script="latn",
        fallback_script="none",
        symbol=symbol,
        no_info=True,
        epoch=0,
    )
    path.write_bytes(data)


def try_to_build(job: Style) -> str:
    """Build a font. One that fails must not hide the results of the others; check.py finds that it is missing."""
    try:
        return build(job)
    except Exception:  # noqa: BLE001 - see above
        return f"FAILED {job.family} {job.style}: {traceback.format_exc()}"


def main() -> None:
    """Build the fonts whose names contain one of the arguments, or all."""
    OUT.mkdir(parents=True, exist_ok=True)
    parts = [part.lower() for part in sys.argv[1:]]
    jobs = [job for job in STYLES if not parts or any(part in job.description.lower() for part in parts)]
    with ProcessPoolExecutor(max_workers=os.cpu_count()) as workers:
        for line in workers.map(try_to_build, jobs):
            print(line, flush=True)


if __name__ == "__main__":
    main()
