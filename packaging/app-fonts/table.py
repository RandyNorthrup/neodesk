"""Writes the two lists of the fonts: fonts.txt for Windows apps, and the fontconfig file for Linux apps.

fonts.txt has every font file, its name, and the Windows font it stands in for (crates/neodesk-compat-core reads it):

file|family|style|Windows font|name in the font list of Windows|file on Windows|full name|PostScript name|family|style

The name in the list and the file on Windows are empty for a font that is a further part of a file there (cambria.ttc has
Cambria and Cambria Math). They come from map/files.txt, the font list in the registry of a new Windows 11.

The last four are the names of the font on Windows, as DirectWrite reports them there (map/fontnames.txt). NeoDesk writes them
into the copies that it makes for Windows apps. The last two are the typographic family and style, and are empty for a font
that has none: Segoe UI Light is a family of its own for most programs, and the light style of Segoe UI for others.
"""
import os
from build import HERE
from styles import STYLES

NAMES = {"Regular": "", "Bold": "Bold", "Italic": "Italic", "Bold Italic": "BoldItalic"}
SYMBOLS = (("wingding.ttf", "Wingdings", "Wingdings"), ("webdings.ttf", "Webdings", "Webdings"), ("NeoDeskDingsTwo.ttf", "NeoDesk Dings Two", "Wingdings 2"),
           ("NeoDeskDingsThree.ttf", "NeoDesk Dings Three", "Wingdings 3"), ("NeoDeskIcons.ttf", "NeoDesk Icons", "Segoe MDL2 Assets"),
           ("NeoDeskFluentIcons.ttf", "NeoDesk Fluent Icons", "Segoe Fluent Icons"))


def rows():
    """The lines of fonts.txt, sorted by name and style."""
    files, names = read("files.txt"), read("fontnames.txt")
    return [row + files.get(row[0], ("", "")) + names[row[0]] for row in base_rows()]


def read(name):
    """A list in the folder map: what belongs to each font file."""
    with open(os.path.join(HERE, "map", name), encoding="utf-8") as lines:
        return {file: tuple(more) for file, *more in (line.rstrip("\n").split("|") for line in lines)}


def base_rows():
    out = [(file(j), j["family"], j["style"], j["win"][0]) for j in STYLES] + [(f, family, "Regular", win) for f, family, win in SYMBOLS]
    return sorted(out, key=lambda r: (r[1], list(NAMES).index(r[2])))


def file(job):
    if job["family"] == "Tahoma":
        return "tahomabd.ttf" if job["style"] == "Bold" else "tahoma.ttf"
    return job["family"].replace(" ", "") + NAMES[job["style"]] + ".ttf"


# Fonts whose main characters come from Noto. Many Linux apps, browsers among them, take only one font for a name, so there
# the Noto font itself has to stand in. Color emoji instead of the ones for text.
NOTO = {
    "Segoe UI Emoji": "Noto Color Emoji", "Segoe UI Historic": "Noto Sans Cuneiform", "Ebrima": "Noto Sans Ethiopic", "Gadugi": "Noto Sans Cherokee",
    "Javanese Text": "Noto Sans Javanese", "Leelawadee UI": "Noto Sans Thai", "Microsoft Himalaya": "Noto Serif Tibetan",
    "Microsoft New Tai Lue": "Noto Sans New Tai Lue", "Microsoft PhagsPa": "Noto Sans PhagsPa", "Microsoft Tai Le": "Noto Sans Tai Le",
    "Microsoft Yi Baiti": "Noto Sans Yi", "Mongolian Baiti": "Noto Sans Mongolian", "Myanmar Text": "Noto Sans Myanmar",
    "Nirmala UI": "Noto Sans Devanagari", "Nirmala Text": "Noto Sans Devanagari",
    "Leelawadee UI Semilight": "Noto Sans Thai Light", "Nirmala UI Semilight": "Noto Sans Devanagari Light", "Nirmala Text Semilight": "Noto Sans Devanagari Light",
    "Microsoft YaHei": "Noto Sans CJK SC", "Microsoft YaHei Light": "Noto Sans CJK SC Light", "Microsoft YaHei UI": "Noto Sans CJK SC",
    "Microsoft YaHei UI Light": "Noto Sans CJK SC Light", "SimSun-ExtG": "Noto Serif CJK SC",
    "SimSun": "Noto Serif CJK SC", "NSimSun": "Noto Serif CJK SC", "SimSun-ExtB": "Noto Serif CJK SC",
    "Microsoft JhengHei": "Noto Sans CJK TC", "Microsoft JhengHei UI": "Noto Sans CJK TC", "MingLiU-ExtB": "Noto Serif CJK TC",
    "Microsoft JhengHei Light": "Noto Sans CJK TC Light", "Microsoft JhengHei UI Light": "Noto Sans CJK TC Light", "PMingLiU-ExtB": "Noto Serif CJK TC",
    "MingLiU_HKSCS-ExtB": "Noto Serif CJK HK", "MingLiU_MSCS-ExtB": "Noto Serif CJK HK",
    "Malgun Gothic": "Noto Sans CJK KR", "Malgun Gothic Semilight": "Noto Sans CJK KR DemiLight",
    "Yu Gothic": "Noto Sans CJK JP", "Yu Gothic Light": "Noto Sans CJK JP Light", "Yu Gothic Medium": "Noto Sans CJK JP Medium",
    "Yu Gothic UI Light": "Noto Sans CJK JP Light", "Yu Gothic UI Semilight": "Noto Sans CJK JP DemiLight", "Yu Gothic UI Semibold": "Noto Sans CJK JP Medium",
    "Yu Gothic UI": "Noto Sans CJK JP", "MS Gothic": "Noto Sans Mono CJK JP", "MS PGothic": "Noto Sans CJK JP", "MS UI Gothic": "Noto Sans CJK JP",
    "MS Mincho": "Noto Serif CJK JP",
}
FONTCONFIG = """<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<!-- Written by packaging/app-fonts/table.py: which font Linux apps get for the name of a Windows font (#142, #153, #155, #258).
     A font of that name that the user installed always comes first. -->
<fontconfig>
{}
  <match target="pattern">
    <test qual="any" name="family"><string>monospace</string></test>
    <edit name="family" mode="prepend" binding="strong"><string>DejaVu Sans Mono</string></edit>
  </match>
</fontconfig>
"""


def text():
    return "".join("|".join(r) + "\n" for r in rows())


def fontconfig():
    names = {win: NOTO.get(win, family) for _, family, _, win in base_rows() if family != win}
    names.update({"MS Shell Dlg": "NeoDesk Dialog", "MS Shell Dlg 2": "Tahoma"})
    return FONTCONFIG.format("\n".join(
        f'  <alias binding="same"><family>{win}</family><accept><family>{names[win]}</family></accept></alias>' for win in sorted(names)))


if __name__ == "__main__":
    open(os.path.join(HERE, "fonts.txt"), "w", encoding="utf-8", newline="\n").write(text())
    config = os.path.join(HERE, "..", "..", "data", "os", "fontconfig", "60-neodesk-windows-fonts.conf")
    open(config, "w", encoding="utf-8", newline="\n").write(fontconfig())
