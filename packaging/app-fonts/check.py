"""Compares the finished fonts with what GDI reports about the Windows fonts they stand in for. Fails on any difference."""
import os, sys
from fontTools.ttLib import TTFont
from build import HERE, OUT, VERSION, Target
from styles import STYLES
from table import rows

Target.load()
fonts = {}
files = {}
for name in sorted(os.listdir(OUT)):
    if name.endswith(".ttf"):
        font = TTFont(os.path.join(OUT, name), lazy=True)
        fonts[(font["name"].getDebugName(1), font["name"].getDebugName(2))] = font
        files[name] = (font["name"].getDebugName(1), font["name"].getDebugName(2))
wrong = 0
for name in files:
    if round(TTFont(os.path.join(OUT, name), lazy=True)["head"].fontRevision, 3) != float(VERSION):
        print(name, "doesn't have the version", VERSION)
        wrong += 1
# fonts.txt tells NeoDesk which font to use for which Windows font
listed = [tuple(line.split("|")) for line in open(os.path.join(HERE, "fonts.txt"), encoding="utf-8").read().splitlines()]
if listed != rows() or {row[0]: row[1:3] for row in listed} != files:
    print("fonts.txt doesn't match the fonts: run table.py")
    wrong += 1
for job in STYLES:
    font, target = fonts.get((job["family"], job["style"])), Target(*job["win"])
    if font is None:
        print("not made:", job["family"], job["style"])
        wrong += 1
        continue
    cmap, advance, scale = font.getBestCmap(), font["hmtx"], font["head"].unitsPerEm / target.em
    for code in range(0x20, 0x7F):
        want = target.widths.get(code)
        if want is not None and (code not in cmap or abs(advance[cmap[code]][0] - want * scale) > 0.51):
            print(f"{job['family']} {job['style']}: U+{code:04X} is {advance[cmap[code]][0] / scale if code in cmap else 'missing'}, Windows {want}")
            wrong += 1
    advanced, left, upper, wide, high = (round(v * scale) for v in target.absent)
    glyph = font["glyf"][".notdef"]
    box = (glyph.xMin, glyph.yMax, glyph.xMax - glyph.xMin, glyph.yMax - glyph.yMin) if glyph.numberOfContours else (0, 0, 0, 0)
    if advance[".notdef"][0] != advanced or any(abs(a - b) > 1 for a, b in zip(box, (left, upper, wide, high))):
        print(f"{job['family']} {job['style']}: a missing character is {advance['.notdef'][0], *box}, Windows {advanced, left, upper, wide, high}")
        wrong += 1
    lines = {size: (up, -down) for group in font["VDMX"].groups for size, (up, down) in group.items()}
    for size, want in enumerate(target.heights, 1):
        if lines.get(size, want) != tuple(want):
            print(f"{job['family']} {job['style']}: line at {size} px is {lines[size]}, Windows {tuple(want)}")
            wrong += 1
print(f"{len(STYLES)} styles compared, {wrong} differences")
sys.exit(bool(wrong))
