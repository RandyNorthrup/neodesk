"""Which free font stands in for which Windows font. One entry per style; the first source with a character gives it."""

STYLE = {(0, 0): "Regular", (1, 0): "Bold", (0, 1): "Italic", (1, 1): "Bold Italic"}
FILE = {(0, 0): "Regular", (1, 0): "Bold", (0, 1): "Italic", (1, 1): "BoldItalic"}
STYLES = []


def add(family, win, weight, italic, *sources, bold=None, **more):
    bold = weight >= 700 if bold is None else bold
    STYLES.append({"family": family, "style": STYLE[(int(bold), italic)], "win": (win, weight, italic), "sources": list(sources), **more})


def keep(path, **axes):
    """A font that already has the widths of the original: its letters stay as they are."""
    return path, {"keep": True, **axes}


def noto_sans(italic=0, **axes):
    return ("NotoSans-Italic.ttf" if italic else "NotoSans.ttf"), axes


def noto_serif(italic=0, **axes):
    return ("NotoSerif-Italic.ttf" if italic else "NotoSerif.ttf"), axes


def dejavu(kind, bold=0, italic=0):
    """For fonts whose license doesn't go together with that of Noto."""
    style = "Bold" * bold + ("Italic" if kind == "Serif" else "Oblique") * italic
    return f"DejaVu{kind}" + (f"-{style}" if style else "") + ".ttf"


def open_sans(italic=0, **axes):
    return ("OpenSans-Italic.ttf" if italic else "OpenSans.ttf"), axes


SY = "DejaVuSans.ttf"
OTHER = ["NotoSansHebrew.ttf", "NotoSansArmenian.ttf", "NotoSansGeorgian.ttf"]
OTHER_SERIF = [x.replace("Sans", "Serif") for x in OTHER]

# Segoe UI and its weights: Selawik has the widths of the upright styles; Open Sans gives the italics and the missing scripts.
for fam, win, w, file in (("NeoDesk UI", "Segoe UI", 400, "selawk"), ("NeoDesk UI", "Segoe UI", 700, "selawkb"), ("NeoDesk UI Light", "Segoe UI Light", 300, "selawkl"),
                          ("NeoDesk UI Semilight", "Segoe UI Semilight", 350, "selawksl"), ("NeoDesk UI Semibold", "Segoe UI Semibold", 600, "selawksb")):
    add(fam, win, w, 0, keep(file + ".ttf"), open_sans(), noto_sans(), *OTHER, SY)
    add(fam, win, w, 1, open_sans(1), noto_sans(1))
add("NeoDesk UI Black", "Segoe UI Black", 900, 0, noto_sans(), bold=False)
add("NeoDesk UI Black", "Segoe UI Black", 900, 1, noto_sans(1), bold=False)

# Arial, Times New Roman, Courier New, Arial Narrow: the Liberation fonts were drawn to the same widths.
for w, i in ((400, 0), (700, 0), (400, 1), (700, 1)):
    b = int(w == 700)
    f = FILE[(b, i)]
    add("NeoDesk Sans", "Arial", w, i, keep(f"LiberationSans-{f}.ttf"), noto_sans(i), *OTHER, SY)
    add("NeoDesk Serif", "Times New Roman", w, i, keep(f"LiberationSerif-{f}.ttf"), noto_serif(i), *OTHER_SERIF, SY)
    add("NeoDesk Mono", "Courier New", w, i, keep(f"LiberationMono-{f}.ttf"), ("NotoSansMono.ttf", {}), "DejaVuSansMono.ttf")
    add("NeoDesk Narrow", "Arial Narrow", w, i, keep(f"LiberationSansNarrow-{f}.ttf"), width_class=3)
    dv = {(0, 0): "", (1, 0): "-Bold", (0, 1): "-Oblique", (1, 1): "-BoldOblique"}[(b, i)]
    add("NeoDesk Wide", "Verdana", w, i, f"DejaVuSans{dv}.ttf", serif_i=True)
    add("NeoDesk Humane", "Trebuchet MS", w, i, f"FiraSans-{f}.ttf", noto_sans(i), *OTHER)
    add("NeoDesk Book", "Georgia", w, i, keep(("Gelasio-Italic.ttf" if i else "Gelasio.ttf"), wght=w), noto_serif(i))
    add("NeoDesk Comic", "Comic Sans MS", w, i, keep(("ComicRelief-Bold.ttf" if b else "ComicRelief-Regular.ttf")), "ShantellSans.ttf", noto_sans(i))
    add("NeoDesk Code", "Consolas", w, i, "Inconsolata.ttf", "NotoSansMono.ttf", "DejaVuSansMono.ttf")
    add("NeoDesk Constance", "Constantia", w, i, (("SourceSerif4-Italic.ttf" if i else "SourceSerif4.ttf"), {"wght": w}), noto_serif(i))
    add("NeoDesk Candid", "Candara", w, i, f"AlegreyaSans-{f}.ttf", noto_sans(i))
    add("NeoDesk Reader", "Sitka Text", w, i, (("Literata-Italic.ttf" if i else "Literata.ttf"), {"wght": w}), noto_serif(i))

add("Tahoma", "Tahoma", 400, 0, "DejaVuSansCondensed.ttf", noto_sans(), serif_i=True, file="tahoma")
add("Tahoma", "Tahoma", 700, 0, "DejaVuSansCondensed-Bold.ttf", noto_sans(), serif_i=True, file="tahomabd")
add("NeoDesk Dialog", "Microsoft Sans Serif", 400, 0, keep("LiberationSans-Regular.ttf"), noto_sans(), *OTHER, SY)
add("NeoDesk Console", "Lucida Console", 400, 0, "DejaVuSansMono.ttf", width_class=4)
add("NeoDesk Lucid", "Lucida Sans Unicode", 400, 0, "DejaVuSans.ttf")
add("NeoDesk Black", "Arial Black", 900, 0, keep("ArchivoBlack-Regular.ttf"), noto_sans(), bold=False)
add("NeoDesk Poster", "Impact", 400, 0, "Anton-Regular.ttf", "SofiaSansExtraCondensed.ttf", noto_sans(), width_class=3)
add("NeoDesk Frank", "Franklin Gothic Medium", 400, 0, "LibreFranklin.ttf", noto_sans())
add("NeoDesk Frank", "Franklin Gothic Medium", 400, 1, "LibreFranklin-Italic.ttf", noto_sans(1))
add("NeoDesk Road", "Bahnschrift", 400, 0, "Barlow-Regular.ttf", "SofiaSans.ttf", noto_sans())
add("NeoDesk Road", "Bahnschrift", 700, 0, "Barlow-Bold.ttf", "SofiaSans.ttf", noto_sans())
# Bahnschrift has five weights in three widths, each with a name of its own.
for part, file, sofia, width in (("", "Barlow", "SofiaSans", 5), (" SemiCondensed", "BarlowSemiCondensed", "SofiaSansSemiCondensed", 4),
                                 (" Condensed", "BarlowCondensed", "SofiaSansCondensed", 3)):
    for name, w, style in ((" Light", 300, "Light"), (" SemiLight", 350, "Light"), ("", 400, "Regular"), ("", 700, "Bold"), (" SemiBold", 600, "SemiBold")):
        if part or name:
            add(f"NeoDesk Road{name}{part}", f"Bahnschrift{name}{part}", w, 0, f"{file}-{style}.ttf", f"{sofia}.ttf", noto_sans(), width_class=width)
add("NeoDesk Print", "Segoe Print", 400, 0, ("ShantellSans.ttf", {"wght": 400}), noto_sans())
add("NeoDesk Print", "Segoe Print", 700, 0, ("ShantellSans.ttf", {"wght": 700}), noto_sans())
add("NeoDesk Script", "Segoe Script", 400, 0, "BadScript-Regular.ttf", noto_sans())
add("NeoDesk Script", "Segoe Script", 700, 0, "BadScript-Regular.ttf", noto_sans())
add("NeoDesk Ink", "Ink Free", 400, 0, "PatrickHand-Regular.ttf", noto_sans(), lining=True)
add("NeoDesk Marker", "MV Boli", 400, 0, "Kalam-Regular.ttf", noto_sans())
add("NeoDesk Gable", "Gabriola", 400, 0, ("CormorantInfant.ttf", {"wght": 500}), noto_serif())
add("NeoDesk Sylva", "Sylfaen", 400, 0, noto_serif(wght=400), *OTHER_SERIF)

GYRE = {(0, 0): "regular", (1, 0): "bold", (0, 1): "italic", (1, 1): "bolditalic"}
for w, i in ((400, 0), (700, 0), (400, 1), (700, 1)):
    b = int(w == 700)
    f = FILE[(b, i)]
    y = GYRE[(b, i)]
    add("NeoDesk Office", "Calibri", w, i, keep(f"Carlito-{f}.ttf"), noto_sans(i), *OTHER)
    add("NeoDesk Paper", "Cambria", w, i, keep(f"Caladea-{f}.ttf"), noto_serif(i), "NotoSansMath-Regular.ttf")
    add("NeoDesk Corbel", "Corbel", w, i, f"Carlito-{f}.ttf", noto_sans(i))
    add("NeoDesk Palace", "Palatino Linotype", w, i, f"texgyrepagella-{y}.otf", dejavu("Serif", b, i))
    add("NeoDesk Antique", "Book Antiqua", w, i, f"texgyrepagella-{y}.otf", dejavu("Serif", b, i))
    add("NeoDesk Geometric", "Century Gothic", w, i, f"texgyreadventor-{y}.otf", dejavu("Sans", b, i))
    casc = (("CascadiaMono-Italic.ttf" if i else "CascadiaMono.ttf"), {"keep": True, "wght": w})
    add("NeoDesk Term", "Cascadia Mono", w, i, casc, "NotoSansMono.ttf", "DejaVuSansMono.ttf")
    add("NeoDesk Term Code", "Cascadia Code", w, i, casc, "NotoSansMono.ttf", "DejaVuSansMono.ttf")
    lit = (("Literata-Italic.ttf" if i else "Literata.ttf"), {"wght": w})
    for part in ("Small", "Subheading", "Heading", "Display", "Banner"):
        add(f"NeoDesk Reader {part}", f"Sitka {part}", w, i, lit, noto_serif(i))
for i in (0, 1):
    for name, w in (("ExtraLight", 200), ("Light", 300), ("SemiLight", 350), ("SemiBold", 600)):
        casc = (("CascadiaMono-Italic.ttf" if i else "CascadiaMono.ttf"), {"keep": True, "wght": w})
        add(f"NeoDesk Term {name}", f"Cascadia Mono {name}", w, i, casc, "NotoSansMono.ttf", "DejaVuSansMono.ttf")
        add(f"NeoDesk Term Code {name}", f"Cascadia Code {name}", w, i, casc, "NotoSansMono.ttf", "DejaVuSansMono.ttf")
    for part in ("Small", "Text", "Subheading", "Heading", "Display", "Banner"):
        mine = "" if part == "Text" else f" {part}"
        add(f"NeoDesk Reader{mine} Semibold", f"Sitka {part} Semibold", 600, i, (("Literata-Italic.ttf" if i else "Literata.ttf"), {"wght": 600}), noto_serif(i))
for w, i in ((300, 0), (600, 0), (300, 1), (600, 1)):
    b = int(w == 600)
    add("NeoDesk Bookman", "Bookman Old Style", w, i, f"texgyrebonum-{GYRE[(b, i)]}.otf", dejavu("Serif", b, i), bold=bool(b))
for i in (0, 1):
    add("NeoDesk Office Light", "Calibri Light", 300, i, ("Carlito-Italic.ttf" if i else "Carlito-Regular.ttf"), noto_sans(i))
    add("NeoDesk Corbel Light", "Corbel Light", 300, i, ("Carlito-Italic.ttf" if i else "Carlito-Regular.ttf"), noto_sans(i))
    add("NeoDesk Candid Light", "Candara Light", 400, i, "AlegreyaSans-LightItalic.ttf" if i else "AlegreyaSans-Light.ttf", noto_sans(i))
add("NeoDesk Paper Math", "Cambria Math", 400, 0, keep("Caladea-Regular.ttf"), "NotoSansMath-Regular.ttf", noto_serif())
add("NeoDesk Century", "Century", 400, 0, "texgyreschola-regular.otf", dejavu("Serif"))
add("NeoDesk Garald", "Garamond", 400, 0, ("EBGaramond.ttf", {"wght": 400}), noto_serif())
add("NeoDesk Garald", "Garamond", 700, 0, ("EBGaramond.ttf", {"wght": 700}), noto_serif())
add("NeoDesk Garald", "Garamond", 400, 1, ("EBGaramond-Italic.ttf", {"wght": 400}), noto_serif(1))

SYMBOLS = ["NotoSansSymbols2-Regular.ttf", "NotoSansSymbols.ttf", "NotoSansMath-Regular.ttf", SY]
add("NeoDesk UI Symbol", "Segoe UI Symbol", 400, 0, keep("selawk.ttf"), open_sans(), noto_sans(), *SYMBOLS)
add("NeoDesk UI Emoji", "Segoe UI Emoji", 400, 0, keep("selawk.ttf"), open_sans(), noto_sans(), "NotoEmoji.ttf", *SYMBOLS)
for w, file in ((400, "selawk"), (700, "selawkb")):
    for part in ("Text", "Display", "Small"):
        add(f"NeoDesk UI Variable {part}", f"Segoe UI Variable {part}", w, 0, file + ".ttf", open_sans(), noto_sans(), *OTHER)
for name, w, file in (("Light", 300, "selawkl"), ("Semilight", 350, "selawksl"), ("Semibold", 600, "selawksb")):
    for part in ("Text", "Display", "Small"):
        add(f"NeoDesk UI Variable {part} {name}", f"Segoe UI Variable {part} {name}", w, 0, file + ".ttf", open_sans(), noto_sans(), *OTHER)

# Fonts for other scripts and for East Asia: their Latin letters, widths, and line heights. The script itself comes from the linked Noto fonts.
for fam, win, bold in (("NeoDesk Korean", "Malgun Gothic", 1), ("NeoDesk Taiwan", "Microsoft JhengHei", 1), ("NeoDesk Taiwan UI", "Microsoft JhengHei UI", 1),
                       ("NeoDesk China", "Microsoft YaHei", 1), ("NeoDesk China UI", "Microsoft YaHei UI", 1), ("NeoDesk Japan UI", "Yu Gothic UI", 1),
                       ("NeoDesk Thai UI", "Leelawadee UI", 1), ("NeoDesk Cherokee", "Gadugi", 1), ("NeoDesk Africa", "Ebrima", 1),
                       ("NeoDesk India UI", "Nirmala UI", 1), ("NeoDesk India", "Nirmala Text", 1), ("NeoDesk Burma", "Myanmar Text", 1), ("NeoDesk Phags", "Microsoft PhagsPa", 1),
                       ("NeoDesk Tai Lue", "Microsoft New Tai Lue", 1), ("NeoDesk Tai Le", "Microsoft Tai Le", 1), ("NeoDesk Historic", "Segoe UI Historic", 0)):
    add(fam, win, 400, 0, "selawk.ttf", open_sans(), noto_sans(), SY)
    if bold:
        add(fam, win, 700, 0, "selawkb.ttf", open_sans(), noto_sans(), SY)
add("NeoDesk Korean Light", "Malgun Gothic Semilight", 300, 0, "selawksl.ttf", open_sans(), noto_sans(), SY)
for fam, win, w, file in (("NeoDesk China Light", "Microsoft YaHei Light", 290, "selawkl"), ("NeoDesk China UI Light", "Microsoft YaHei UI Light", 290, "selawkl"),
                          ("NeoDesk Taiwan Light", "Microsoft JhengHei Light", 290, "selawkl"), ("NeoDesk Taiwan UI Light", "Microsoft JhengHei UI Light", 290, "selawkl"),
                          ("NeoDesk Japan UI Light", "Yu Gothic UI Light", 300, "selawkl"), ("NeoDesk Japan UI Semilight", "Yu Gothic UI Semilight", 350, "selawksl"),
                          ("NeoDesk Japan UI Semibold", "Yu Gothic UI Semibold", 600, "selawksb"), ("NeoDesk Thai UI Semilight", "Leelawadee UI Semilight", 350, "selawksl"),
                          ("NeoDesk India UI Semilight", "Nirmala UI Semilight", 350, "selawksl"), ("NeoDesk India Semilight", "Nirmala Text Semilight", 350, "selawksl")):
    add(fam, win, w, 0, file + ".ttf", open_sans(), noto_sans(), SY)
add("NeoDesk Japan", "Yu Gothic", 400, 0, noto_sans(), SY)
add("NeoDesk Japan", "Yu Gothic", 700, 0, noto_sans(), SY)
add("NeoDesk Japan Medium", "Yu Gothic Medium", 500, 0, noto_sans(), SY)
add("NeoDesk Japan Light", "Yu Gothic Light", 300, 0, noto_sans(), SY)
for fam, win in (("NeoDesk Gothic", "MS Gothic"), ("NeoDesk PGothic", "MS PGothic"), ("NeoDesk UI Gothic", "MS UI Gothic")):
    add(fam, win, 400, 0, "Inconsolata.ttf" if win == "MS Gothic" else noto_sans(), noto_sans(), SY)
for fam, win in (("NeoDesk Mincho", "MS Mincho"), ("NeoDesk Song", "SimSun"), ("NeoDesk New Song", "NSimSun"), ("NeoDesk Song Ext", "SimSun-ExtB"),
                 ("NeoDesk Song Ext Two", "SimSun-ExtG"), ("NeoDesk Ming Ext", "MingLiU-ExtB"), ("NeoDesk Ming Ext HK", "MingLiU_HKSCS-ExtB"),
                 ("NeoDesk Ming Ext Macao", "MingLiU_MSCS-ExtB")):
    add(fam, win, 400, 0, "Inconsolata.ttf", ("NotoSansMono.ttf", {}), noto_serif(), SY)
add("NeoDesk PMing Ext", "PMingLiU-ExtB", 400, 0, noto_serif(), SY)
add("NeoDesk Mongolian", "Mongolian Baiti", 400, 0, noto_serif(), SY)
add("NeoDesk Yi", "Microsoft Yi Baiti", 400, 0, noto_sans(), SY)
add("NeoDesk Himalaya", "Microsoft Himalaya", 400, 0, noto_serif(), SY)
add("NeoDesk Java", "Javanese Text", 400, 0, noto_serif(), SY)
