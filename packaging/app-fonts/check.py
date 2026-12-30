"""Compare the finished fonts with what GDI reports about the Windows fonts they stand in for."""

import sys
from collections.abc import Iterator

from common import HERE, OUT, VERSION, Font, Table, measured
from emoji import FILE, is_flag
from fontTools.ttLib import TTFont
from styles import STYLES, Style
from table import rows
from target import Target

PRINTABLE = range(0x20, 0x7F)
# A width is a whole number, so it can be off by half a unit
ROUNDING = 0.51


def compare(job: Style, font: Font) -> Iterator[str]:
    """Report what is different in one style."""
    target = Target(*job.win)
    cmap, advances, scale = font.getBestCmap(), font["hmtx"], font["head"].unitsPerEm / target.em
    for code in PRINTABLE:
        want = target.widths.get(code)
        have = advances[cmap[code]][0] if code in cmap else None
        if want is not None and (have is None or abs(have - want * scale) > ROUNDING):
            yield f"U+{code:04X} is {'missing' if have is None else have / scale}, Windows {want}"
    advance, *frame = (round(value * scale) for value in target.absent)
    drawn, box = font["glyf"][".notdef"], [0, 0, 0, 0]
    if drawn.numberOfContours:
        box = [drawn.xMin, drawn.yMax, drawn.xMax - drawn.xMin, drawn.yMax - drawn.yMin]
    if advances[".notdef"][0] != advance or any(abs(a - b) > 1 for a, b in zip(box, frame, strict=True)):
        yield f"a missing character is {advances['.notdef'][0], *box}, Windows {advance, *frame}"
    lines = {size: (up, -down) for group in font["VDMX"].groups for size, (up, down) in group.items()}
    for size, height in enumerate(target.heights, 1):
        if lines.get(size, height) != height:
            yield f"line at {size} px is {lines[size]}, Windows {height}"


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
    wrong += compare_emoji(TTFont(emoji))
    print(*wrong, f"{len(STYLES)} styles compared, {len(wrong)} differences", sep="\n")
    sys.exit(bool(wrong))


if __name__ == "__main__":
    main()
