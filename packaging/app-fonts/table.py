"""Write the two lists of the fonts: fonts.txt for Windows apps, and the fontconfig file for Linux apps.

fonts.txt has every font file, its name, and the Windows font it stands in for (crates/neodesk-compat-core reads it):

file|family|style|Windows font|name in the font list of Windows|file on Windows|
full name|PostScript name|family|style|family|style

The name in the list and the file on Windows are empty for a font that is a further part of a file there (cambria.ttc
has Cambria and Cambria Math). They come from map/files.txt, the font list in the registry of a new Windows 11.

The last six are the names of the font on Windows, as DirectWrite reports them there (map/fontnames.txt). NeoDesk writes
them into the copies that it makes for Windows apps. After the full name and the PostScript name come the typographic
family and style. They are empty for a font that has none: Segoe UI Light is a family of its own for most programs, and
the light style of Segoe UI for others. The last two are the family and style that DirectWrite lists the font under.
They are only there if DirectWrite would get them wrong from the other names: it doesn't know the word "Semilight".
"""

from common import HERE
from styles import STYLES, Style

NAMES = {"Regular": "", "Bold": "Bold", "Italic": "Italic", "Bold Italic": "BoldItalic"}
SYMBOLS = (
    ("wingding.ttf", "Wingdings", "Wingdings"),
    ("webdings.ttf", "Webdings", "Webdings"),
    ("NeoDeskDingsTwo.ttf", "NeoDesk Dings Two", "Wingdings 2"),
    ("NeoDeskDingsThree.ttf", "NeoDesk Dings Three", "Wingdings 3"),
    ("NeoDeskIcons.ttf", "NeoDesk Icons", "Segoe MDL2 Assets"),
    ("NeoDeskFluentIcons.ttf", "NeoDesk Fluent Icons", "Segoe Fluent Icons"),
)
# Fonts whose main characters come from Noto. Many Linux apps, browsers among them, take only one font for a name, so
# there the Noto font itself has to stand in. Color emoji instead of the ones for text.
NOTO = {
    "Segoe UI Emoji": "Noto Color Emoji",
    "Segoe UI Historic": "Noto Sans Cuneiform",
    "Ebrima": "Noto Sans Ethiopic",
    "Gadugi": "Noto Sans Cherokee",
    "Javanese Text": "Noto Sans Javanese",
    "Leelawadee UI": "Noto Sans Thai",
    "Microsoft Himalaya": "Noto Serif Tibetan",
    "Microsoft New Tai Lue": "Noto Sans New Tai Lue",
    "Microsoft PhagsPa": "Noto Sans PhagsPa",
    "Microsoft Tai Le": "Noto Sans Tai Le",
    "Microsoft Yi Baiti": "Noto Sans Yi",
    "Mongolian Baiti": "Noto Sans Mongolian",
    "Myanmar Text": "Noto Sans Myanmar",
    "Nirmala UI": "Noto Sans Devanagari",
    "Nirmala Text": "Noto Sans Devanagari",
    "Leelawadee UI Semilight": "Noto Sans Thai Light",
    "Nirmala UI Semilight": "Noto Sans Devanagari Light",
    "Nirmala Text Semilight": "Noto Sans Devanagari Light",
    "Microsoft YaHei": "Noto Sans CJK SC",
    "Microsoft YaHei Light": "Noto Sans CJK SC Light",
    "Microsoft YaHei UI": "Noto Sans CJK SC",
    "Microsoft YaHei UI Light": "Noto Sans CJK SC Light",
    "SimSun-ExtG": "Noto Serif CJK SC",
    "SimSun": "Noto Serif CJK SC",
    "NSimSun": "Noto Serif CJK SC",
    "SimSun-ExtB": "Noto Serif CJK SC",
    "Microsoft JhengHei": "Noto Sans CJK TC",
    "Microsoft JhengHei UI": "Noto Sans CJK TC",
    "MingLiU-ExtB": "Noto Serif CJK TC",
    "Microsoft JhengHei Light": "Noto Sans CJK TC Light",
    "Microsoft JhengHei UI Light": "Noto Sans CJK TC Light",
    "PMingLiU-ExtB": "Noto Serif CJK TC",
    "MingLiU_HKSCS-ExtB": "Noto Serif CJK HK",
    "MingLiU_MSCS-ExtB": "Noto Serif CJK HK",
    "Malgun Gothic": "Noto Sans CJK KR",
    "Malgun Gothic Semilight": "Noto Sans CJK KR DemiLight",
    "Yu Gothic": "Noto Sans CJK JP",
    "Yu Gothic Light": "Noto Sans CJK JP Light",
    "Yu Gothic Medium": "Noto Sans CJK JP Medium",
    "Yu Gothic UI Light": "Noto Sans CJK JP Light",
    "Yu Gothic UI Semilight": "Noto Sans CJK JP DemiLight",
    "Yu Gothic UI Semibold": "Noto Sans CJK JP Medium",
    "Yu Gothic UI": "Noto Sans CJK JP",
    "MS Gothic": "Noto Sans Mono CJK JP",
    "MS PGothic": "Noto Sans CJK JP",
    "MS UI Gothic": "Noto Sans CJK JP",
    "MS Mincho": "Noto Serif CJK JP",
}
# Names that aren't those of a font
DIALOG_NAMES = {"MS Shell Dlg": "NeoDesk Dialog", "MS Shell Dlg 2": "Tahoma"}
FONTCONFIG = """<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<!-- Written by packaging/app-fonts/table.py: which font Linux apps get for the name of a Windows font (#142, #153,
     #155, #258). A font of that name that the user installed always comes first. -->
<fontconfig>
{}
  <match target="pattern">
    <test qual="any" name="family"><string>monospace</string></test>
    <edit name="family" mode="prepend" binding="strong"><string>DejaVu Sans Mono</string></edit>
  </match>
</fontconfig>
"""


def rows() -> list[tuple[str, ...]]:
    """Return the lines of fonts.txt, sorted by name and style."""
    files, names = read("files.txt"), read("fontnames.txt")
    return [row + files.get(row[0], ("", "")) + names[row[0]] for row in base_rows()]


def read(name: str) -> dict[str, tuple[str, ...]]:
    """Read a list in the folder map: what belongs to each font file."""
    lines = (HERE / "map" / name).read_text(encoding="utf-8").splitlines()
    return {file: tuple(more) for file, *more in (line.split("|") for line in lines)}


def base_rows() -> list[tuple[str, str, str, str]]:
    """Return file, family, style, and Windows font of all fonts."""
    styles = list(NAMES)
    out = [(file(job), job.family, job.style, job.win[0]) for job in STYLES]
    out += [(name, family, "Regular", win) for name, family, win in SYMBOLS]
    return sorted(out, key=lambda row: (row[1], styles.index(row[2])))


def file(job: Style) -> str:
    """Return the name of a font's file."""
    return f"{job.file or job.family.replace(' ', '') + NAMES[job.style]}.ttf"


def fontconfig() -> str:
    """Return the file for fontconfig."""
    names = {win: NOTO.get(win, family) for _, family, _, win in base_rows() if family != win} | DIALOG_NAMES
    aliases = (
        f'  <alias binding="same"><family>{win}</family><accept><family>{name}</family></accept></alias>'
        for win, name in sorted(names.items())
    )
    return FONTCONFIG.format("\n".join(aliases))


def main() -> None:
    """Write both lists."""
    lines = "".join("|".join(row) + "\n" for row in rows())
    (HERE / "fonts.txt").write_text(lines, encoding="utf-8", newline="\n")
    config = HERE.parents[1] / "data" / "os" / "fontconfig" / "60-neodesk-windows-fonts.conf"
    config.write_text(fontconfig(), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
