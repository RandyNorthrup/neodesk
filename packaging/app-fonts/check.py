"""Compare the finished fonts with what GDI reports about the Windows fonts they stand in for."""

import math
import sys
from collections import defaultdict
from collections.abc import Iterator

from common import HERE, ONE, OUT, SYMBOL_TABLE, VERSION, Font, Table, divided, measured, scaled
from emoji import AS_PICTURE, FILE, is_flag
from fontTools.ttLib import TTFont
from sizes import ALWAYS, BOLD_SIZES, SIZES, WIDEST, bold_sizes, rounded
from styles import STYLES, Style
from table import SYMBOLS, rows
from target import SCRIPT_FIELDS, Target

PRINTABLE = range(0x20, 0x7F)
# fontTools sets this flag of the head table when every glyph begins at its side space
AT_SIDE_SPACE = 0b10
# A width is a whole number, so it can be off by half a unit
ROUNDING = 0.51


def compare(job: Style, font: Font) -> Iterator[str]:
    """Report what is different in one style."""
    target = Target(*job.win)
    cmap, advances, scale = font.getBestCmap(), font["hmtx"], font["head"].unitsPerEm / target.em
    for code, want in target.widths.items():
        have = advances[cmap[code]][0] if code in cmap else None
        # programs that know about this sign ask for no width of it, others would show a box
        if (have is None and code not in PRINTABLE) or code == AS_PICTURE:
            continue
        if have is None or abs(have - want * scale) > ROUNDING:
            yield f"U+{code:04X} is {'missing' if have is None else have / scale}, Windows {want}"
    advance, *frame = (round(value * scale) for value in target.absent)
    drawn, box = font["glyf"][".notdef"], [0, 0, 0, 0]
    if drawn.numberOfContours:
        box = [drawn.xMin, drawn.yMax, drawn.xMax - drawn.xMin, drawn.yMax - drawn.yMin]
    if advances[".notdef"][0] != advance or any(abs(a - b) > 1 for a, b in zip(box, frame, strict=True)):
        yield f"a missing character is {advances['.notdef'][0], *box}, Windows {advance, *frame}"
    yield from compare_numbers(target, font, scale)
    yield from compare_sizes(target, font)


def compare_sizes(target: Target, font: Font) -> Iterator[str]:
    """Report what the font does differently at single sizes."""
    groups = font["VDMX"].groups if "VDMX" in font else []
    lines = {size: (up, -down) for group in groups for size, (up, down) in group.items()}
    if lines != target.lines:
        yield f"the table has lines for {sorted(lines)}, Windows {sorted(target.lines)}"
    em, ascent, descent = font["head"].unitsPerEm, font["OS/2"].usWinAscent, font["OS/2"].usWinDescent
    for size, height in enumerate(target.heights, 1):
        # Windows has no letters of 1 pixel
        line = lines.get(size) or tuple(scaled(part, divided(max(size, 2) * ONE, em)) for part in (ascent, descent))
        if line != height:
            yield f"line at {size} px is {line}, Windows {height}"
    exact = font["head"].flags & ~AT_SIDE_SPACE == ALWAYS and "hdmx" not in font
    if exact != target.scaled:
        yield f"the widths are {'scaled' if exact else 'whole'}, but not on Windows"
    if not target.scaled:
        yield from compare_widths(target, font)
        if (BOLD_SIZES in font) != bool(target.bold):
            yield f"it says {'' if BOLD_SIZES in font else 'nothing '}where the widths of bold letters come from"
        elif target.bold and font[BOLD_SIZES].data != bold_sizes(font, target):
            yield "the widths of bold letters come from other sizes"


def compare_widths(target: Target, font: Font) -> Iterator[str]:
    """Report which characters have another width at a size."""
    records = font["hdmx"].hdmx if "hdmx" in font else {}
    names = font.getBestCmap() or font["cmap"].getcmap(3, SYMBOL_TABLE).cmap
    names = {code: name for code, name in names.items() if code in target.widths and code != AS_PICTURE}
    # if some letters have widths of their own and others are scaled, a font can only say it for all letters of a size
    for size in target.whole if target.starts else SIZES:
        have, wanted = records.get(size) or rounded(font, size), defaultdict(set)
        for code, width in target.at(size, names).items():
            wanted[names[code]].add(min(width, WIDEST))
        for name, widths in wanted.items():
            if min(have[name], WIDEST) not in widths:
                yield f"{name} is {have[name]} wide at {size} px, Windows {widths}"


def compare_numbers(target: Target, font: Font, scale: float) -> Iterator[str]:
    """Report what the font says differently about itself."""
    measures, line, angle = font["OS/2"], font["hhea"], font["post"].italicAngle
    below = [getattr(measures, f"ySubscript{field}") for field in SCRIPT_FIELDS]
    above = [getattr(measures, f"ySuperscript{field}") for field in SCRIPT_FIELDS]
    heights = [measures.sCapHeight, measures.sxHeight]
    for name, have, want in (
        ("flags are", [measures.fsSelection], [target.flags]),
        ("slope is", [line.caretSlopeRise, line.caretSlopeRun], target.slope),
        ("angle is", [math.floor(angle * 10)], [round(target.angle * 10)]),
        ("smallest size is", [font["head"].lowestRecPPEM], [target.smallest]),
        ("caret is moved by", [line.caretOffset], [round(target.caret * scale)]),
        ("line gap is", [line.lineGap], [round(target.gap * scale)]),
        ("heights are", heights, [round(target.capitals * scale), round(target.small * scale)]),
        ("same width is", [font["post"].isFixedPitch], [target.same_width]),
        ("subscript is", below, [round(value * scale) for value in target.subscript]),
        ("superscript is", above, [round(value * scale) for value in target.superscript]),
        ("character sets are", [measures.ulCodePageRange1, measures.ulCodePageRange2], target.character_sets),
    ):
        if have != want:
            yield f"{name} {have}, Windows {want}"


def joined(font: Font, codes: list[int]) -> list[str]:
    """Return the glyphs of a group of characters, joined by the ligatures of the font in their order."""
    cmap = font.getBestCmap()
    names = [cmap[code] for code in codes]
    for lookup in font["GSUB"].table.LookupList.Lookup:
        ligatures: dict[str, list[Table]] = {}
        for table in lookup.SubTable:
            ligatures |= getattr(table, "ExtSubTable", table).ligatures
        at = 0
        while at < len(names):
            for ligature in ligatures.get(names[at], ()):
                end = at + 1 + len(ligature.Component)
                if names[at + 1 : end] == ligature.Component:
                    names[at:end] = [ligature.LigGlyph]
                    break
            at += 1
    return names


def compare_emoji(font: Font) -> Iterator[str]:
    """Report which emoji are not one picture in color, or for a flag two letters, or not as wide as on Windows."""
    lines = measured("emoji")
    next(lines)
    for line in lines:
        group, count, width, *_ = line.split("|")
        # Windows shows empty boxes after the flag of a part of a country
        if "missing" in count:
            continue
        codes = [int(code, 16) for code in group.split("-")]
        glyphs = joined(font, codes)
        advance = sum(font["hmtx"][name][0] for name in glyphs)
        colored = sum(name in font["COLR"].ColorLayers for name in glyphs)
        wanted = (len(codes), 0, int(width)) if is_flag(codes) else (1, 1, int(width))
        if (len(glyphs), colored, advance) != wanted:
            yield f"{group}: {len(glyphs)} glyphs, {colored} in color, width {advance} instead of {wanted}"


def main() -> None:
    """Compare all fonts, and the list of them that NeoDesk reads."""
    fonts, files, wrong = {}, {}, []
    emoji = OUT / "wine" / FILE
    for path in [*sorted(OUT.glob("*.ttf")), emoji]:
        font = TTFont(path, lazy=True)
        name = (font["name"].getDebugName(1), font["name"].getDebugName(2))
        fonts[name], files[path.name] = font, name
        if round(font["head"].fontRevision, 3) != float(VERSION):
            wrong.append(f"{path.name} doesn't have the version {VERSION}")
    # fonts.txt tells NeoDesk which font to use for which Windows font
    listed = [tuple(line.split("|")) for line in (HERE / "fonts.txt").read_text(encoding="utf-8").splitlines()]
    if listed != rows() or {row[0]: row[1:3] for row in listed} != files:
        wrong.append("fonts.txt doesn't match the fonts: run table.py")
    for job in STYLES:
        made = fonts.get((job.family, job.style))
        found = compare(job, made) if made else ["not made"]
        wrong += [f"{job.family} {job.style}: {difference}" for difference in found]
    for _, family, windows in SYMBOLS:
        target, font = Target(windows, 400, 0), fonts[family, "Regular"]
        found = [*compare_numbers(target, font, 1), *compare_sizes(target, font)]
        wrong += [f"{family}: {difference}" for difference in found]
    wrong += compare_emoji(TTFont(emoji))
    print(*wrong, f"{len(STYLES) + len(SYMBOLS)} styles compared, {len(wrong)} differences", sep="\n")
    sys.exit(bool(wrong))


if __name__ == "__main__":
    main()
