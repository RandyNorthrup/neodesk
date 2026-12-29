"""The picture fonts of Windows: Wingdings 1 to 3 and Webdings from free Unicode symbol fonts, the two icon fonts from
Fluent UI System Icons. Each picture gets the place, size, and width GDI reports (measured/pictures), its shape comes from the free font."""
import json, math, os, re, sys, unicodedata
from fontTools.fontBuilder import FontBuilder
from fontTools.ttLib import TTFont, newTable
from fontTools.ttLib.tables._g_l_y_f import Glyph, GlyphCoordinates
from fontTools.ttLib.tables.ttProgram import Program
from fontTools.varLib.instancer import instantiateVariableFont
from build import FONTS, HEAD, HERE, OUT, VERSION, Source, Target, add_sizes, hint, measured

BOXES = {}
for line in measured("pictures"):
    f, _, _, em, rest = line.rstrip("\n").split("|")
    BOXES[f] = {int(a, 16): tuple(int(v) for v in b.split(",")) for a, b in (x.split(":") for x in rest.split())}
_src = {}


def source(path, **axes):
    if path not in _src:
        _src[path] = Source(path, axes)
    return _src[path]


UNICODE = ["NotoSansSymbols2-Regular.ttf", "NotoSansSymbols.ttf", "NotoEmoji.ttf", "NotoSans.ttf", "NotoSansMath-Regular.ttf",
           "DejaVuSans.ttf", "NotoSansSC.ttf", "NotoSansKR.ttf"]


def character(c):
    """Outline of a Unicode character: (points, flags, ends) in parts of the em."""
    for p in UNICODE:
        s = source(p)
        if c in s.cmap:
            _, pts, flags, ends = s.outline(s.cmap[c])
            if pts:
                return [(x / s.em, y / s.em) for x, y in pts], flags, ends
    return None


def text(string):
    pts, flags, ends, at = [], [], [], 0.0
    for ch in string:
        for p in ["NotoSans.ttf"] + UNICODE:
            s = source(p)
            if ord(ch) in s.cmap:
                adv, a, b, c = s.outline(s.cmap[ord(ch)])
                ends += [len(pts) + e for e in c]
                pts += [(at + x / s.em, y / s.em) for x, y in a]
                flags += b
                at += adv / s.em
                break
        else:
            return None
    return pts, flags, ends


class Icons:
    def __init__(self):
        self.free = {}
        for f in ("Regular", "Filled"):
            for n, c in json.load(open(os.path.join(FONTS, f"FluentSystemIcons-{f}.json"))).items():
                m = re.fullmatch(r"ic_fluent_(.+)_(\d+)_(regular|filled)", n)
                if m:
                    self.free.setdefault((m[1], m[3]), {})[int(m[2])] = (f, c)
        self.names, self.map = {}, {}
        for l in open(os.path.join(HERE, "map", "names.txt"), encoding="utf-8"):
            c, *both = l.rstrip("\n").split("|")
            for key, name in zip(("Segoe MDL2 Assets", "Segoe Fluent Icons"), both):
                if name:
                    self.names.setdefault(key, {})[int(c, 16)] = name
        for l in open(os.path.join(HERE, "map", "iconmap.txt"), encoding="utf-8"):
            if l.strip():
                a, b = l.rstrip("\n").split(" ", 1)
                self.map[a] = b
        self.unknown = set()
        # The first icon range, which apps for Windows 8 use: the names of the Symbol enumeration
        self.old = {}
        for l in open(os.path.join(HERE, "map", "old.txt")):
            start, *names = l.split()
            self.old.update({int(start, 16) + i: n for i, n in enumerate(names) if n != "-"})

    def fluent(self, name, filled=False):
        kinds = ("filled", "regular") if filled else ("regular", "filled")
        for k in kinds:
            sizes = self.free.get((name, k))
            if sizes:
                size = min(sizes, key=lambda s: (abs(s - 20), s))
                f, c = sizes[size]
                s = source(f"FluentSystemIcons-{f}.ttf")
                if c in s.cmap:
                    _, pts, flags, ends = s.outline(s.cmap[c])
                    return [(x / s.em, y / s.em) for x, y in pts], flags, ends
        return None

    def family(self, n):
        """Names that differ only by a number."""
        m = re.fullmatch(r"(Mob|Vertical|Band)?Battery(\d+)", n)
        if m:
            level = int(m[2]) if m[1] != "Band" else round(int(m[2]) * 10 / 6)
            return f"battery_{level}" + ("|" if m[1] == "Vertical" else "")
        if re.fullmatch(r"(Mob|Vertical)?BatteryCharging\d+|(Mob)?BatteryUnknownCharging", n):
            return "battery_charge" + ("|" if n.startswith("Vertical") else "")
        if re.fullmatch(r"(Mob)?BatterySaver\d+", n):
            return "battery_saver"
        if re.fullmatch(r"(Mob|Vertical)?BatteryUnknown", n):
            return "battery_warning" + ("|" if n.startswith("Vertical") else "")
        m = re.fullmatch(r"(?:SignalBars|MobSignal|SignalBarsVPN|SignalBarsVPNRoaming)(\d)", n)
        if m:
            return f"cellular_data_{6 - int(m[1])}"
        if n in ("ZeroBars", "OneBar", "TwoBars", "ThreeBars", "FourBars"):
            return f"cellular_data_{5 - ('ZeroBars', 'OneBar', 'TwoBars', 'ThreeBars', 'FourBars').index(n)}"
        m = re.fullmatch(r"(?:Mob)?Wifi(?:VPN)?(\d)", n)
        if m:
            return f"wifi_{max(1, 5 - min(int(m[1]), 4))}"
        if re.fullmatch(r"WifiError\d", n):
            return "wifi_off"
        if re.fullmatch(r"(Mob)?WifiWarning\d", n):
            return "wifi_warning"
        if re.fullmatch(r"(Mob)?WifiCall(Bars|\d)", n):
            return "wifi_1"
        if n.startswith("NUIFP"):
            return "fingerprint"
        if n.startswith("DialShape"):
            return "circle"
        return None

    def shape(self, name):
        n = name
        if n in self.map:
            return self.one(self.map[n])
        f = self.family(n)
        if f:
            return self.one(f)
        m = re.fullmatch(r"Dial(\d+)", n)
        if m:
            return dial(int(m[1]) * math.pi / 8 - math.pi / 16)
        m = re.fullmatch(r"(Stapling|HolePunch)(Portrait|Landscape|Off)(\w*)", n)
        if m:
            return self.finishing(*m.groups())
        words = [w.lower() for w in re.findall(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+|\d+", n)]
        fill = len(words) > 1 and words[-1] in ("solid", "fill", "filled", "full")
        got = self.fluent("_".join(words[:-1] if fill else words), fill)
        if got:
            return got
        if n.endswith("Mirrored"):
            got = self.shape(n[:-8])
            return got and mirror(got)
        self.unknown.add(n)
        return None

    def one(self, spec):
        for s in spec.split("/") if not spec.startswith(("%", "@")) else [spec]:
            if s.startswith("%"):
                got = text(s[1:])
            elif s.startswith("@"):
                got = badge(self.fluent("circle"), text(s[1:]))
            else:
                m = re.fullmatch(r"([a-z0-9_]+)(\+f)?([~^|]?)", s)
                got = self.fluent(m[1], bool(m[2]))
                if got and m[3]:
                    got = {"~": mirror, "^": flip, "|": turn}[m[3]](got)
            if got:
                return got
        self.unknown.add("-> " + spec)
        return None

    def finishing(self, kind, page, where):
        base = self.fluent("document" if page != "Landscape" else "document_landscape")
        if page == "Off":
            return base
        xs, ys = [p[0] for p in base[0]], [p[1] for p in base[0]]
        x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
        w, h = x1 - x0, y1 - y0
        inset, long, thin = 0.17 * w, 0.16 * w, 0.055 * w
        side = [s for s in ("Left", "Right", "Top", "Bottom") if s in where]
        spots = []
        if "BookBinding" in where:
            spots = [(x0 + w / 2, y0 + h * k, 1) for k in (0.3, 0.7)]
        elif where.startswith("Two") or kind == "HolePunch":
            s = side[-1]
            spots = [((x0 + inset if s == "Left" else x1 - inset), y0 + h * k, 1) if s in ("Left", "Right") else (x0 + w * k, (y1 - inset if s == "Top" else y0 + inset), 0) for k in (0.3, 0.7)]
        else:
            spots = [(x0 + inset * 1.3 if "Left" in side else x1 - inset * 1.3, y1 - inset * 1.3 if "Top" in side else y0 + inset * 1.3, 0)]
        out = [list(base[0]), list(base[1]), list(base[2])]
        for x, y, up in spots:
            a, b = (thin, thin) if kind == "HolePunch" else ((thin / 2, long / 2) if up else (long / 2, thin / 2))
            out[0] += [(x - a, y - b), (x - a, y + b), (x + a, y + b), (x + a, y - b)]
            out[1] += [1] * 4
            out[2].append(len(out[0]) - 1)
        return tuple(out)


def remake(shape, f, turned):
    pts, flags, ends = shape
    pts = [f(x, y) for x, y in pts]
    if not turned:
        return pts, flags, ends
    p2, f2, start = [], [], 0
    for e in ends:
        p2 += pts[start:e + 1][::-1]
        f2 += list(flags[start:e + 1])[::-1]
        start = e + 1
    return p2, f2, ends


mirror = lambda s: remake(s, lambda x, y: (-x, y), True)
flip = lambda s: remake(s, lambda x, y: (x, -y), True)
turn = lambda s: remake(s, lambda x, y: (-y, x), False)


def bounds(pts):
    return min(p[0] for p in pts), min(p[1] for p in pts), max(p[0] for p in pts), max(p[1] for p in pts)


def badge(ring, label):
    if not ring or not label:
        return None
    a, b = bounds(ring[0]), bounds(label[0])
    k = 0.42 * (a[2] - a[0]) / max(b[2] - b[0], b[3] - b[1])
    cx, cy = (a[0] + a[2]) / 2, (a[1] + a[3]) / 2
    mx, my = (b[0] + b[2]) / 2, (b[1] + b[3]) / 2
    return ring[0] + [(cx + (x - mx) * k, cy + (y - my) * k) for x, y in label[0]], list(ring[1]) + list(label[1]), list(ring[2]) + [len(ring[0]) + e for e in label[2]]


def dial(angle):
    n, r, t = 24, 0.5, 0.05
    def circle(radius, back):
        c = [(radius * (1 / math.cos(math.pi / n) if i % 2 else 1) * math.sin(i * math.pi / n), radius * (1 / math.cos(math.pi / n) if i % 2 else 1) * math.cos(i * math.pi / n)) for i in range(2 * n)]
        fl = [1 - i % 2 for i in range(2 * n)]
        return (c[:1] + c[1:][::-1], fl[:1] + fl[1:][::-1]) if back else (c, fl)
    (a, fa), (b, fb) = circle(r, False), circle(r - t, True)
    s, c = math.sin(angle), math.cos(angle)
    hand = [(-t * 0.6, 0.18), (-t * 0.6, r - t), (t * 0.6, r - t), (t * 0.6, 0.18)]
    hand = [(x * c + y * s, y * c - x * s) for x, y in hand]
    return a + b + hand, fa + fb + [1] * 4, [len(a) - 1, len(a) + len(b) - 1, len(a) + len(b) + 3]


def make(family, win, shapes, symbol, credit, licence):
    t = Target(win, 400, 0)
    em, boxes = t.em, BOXES[win]
    order, glyphs, hmtx, cmap = [".notdef"], {}, {}, {}
    def put(name, shape, box):
        x, y, w, h, adv = box
        g = Glyph()
        g.numberOfContours = 0
        if shape and shape[0] and w > 1 and h > 1:
            pts, flags, ends = shape
            a = bounds(pts)
            sw, sh = max(a[2] - a[0], 1e-6), max(a[3] - a[1], 1e-6)
            kx, ky = w / sw, h / sh
            k = min(kx, ky)
            # fills the box when it nearly has its proportions, else it keeps its own
            kx, ky = min(kx, k * 1.15), min(ky, k * 1.15)
            cx, cy, mx, my = x + w / 2, y - h / 2, (a[0] + a[2]) / 2, (a[1] + a[3]) / 2
            g.numberOfContours, g.endPtsOfContours, g.flags = len(ends), list(ends), bytearray(int(f) & 1 for f in flags)
            g.coordinates = GlyphCoordinates([(round(cx + (px - mx) * kx), round(cy + (py - my) * ky)) for px, py in pts])
            g.program = Program()
            g.program.fromBytecode(b"")
        glyphs[name], hmtx[name] = g, adv
    glyphs[".notdef"], hmtx[".notdef"] = t.absent_glyph(1)
    missing = []
    for c, box in sorted(boxes.items()):
        s = shapes(c)
        if s is None and box[2] > 1:
            missing.append(c)
            continue
        name = f"u{(0xF000 + c) if symbol else c:04X}"
        order.append(name)
        put(name, s, box)
        cmap[(0xF000 + c) if symbol else c] = name
    fb = FontBuilder(em, isTTF=True)
    fb.updateHead(**HEAD)
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyphs)
    gl = fb.font["glyf"]
    fb.setupHorizontalMetrics({n: (hmtx[n], gl[n].xMin if gl[n].numberOfContours else 0) for n in order})
    fb.setupHorizontalHeader(ascent=t.mac[0], descent=t.mac[1], lineGap=0)
    ps = family.replace(" ", "")
    fb.setupNameTable({}, mac=False)
    for i, v in {0: credit, 1: family, 2: "Regular", 3: "NeoDesk;" + ps, 4: family, 5: f"Version {VERSION}", 6: ps, 13: licence}.items():
        fb.font["name"].setName(v, i, 3, 1, 0x409)
    fb.setupOS2(version=4, usWeightClass=400, usWidthClass=5, fsType=0, xAvgCharWidth=t.average, sTypoAscender=t.typo[0], sTypoDescender=t.typo[1], sTypoLineGap=t.typo[2],
                usWinAscent=t.win[0], usWinDescent=t.win[1], yStrikeoutSize=t.strike[0], yStrikeoutPosition=t.strike[1], fsSelection=0x40, achVendID="NEOD",
                ulCodePageRange1=0x80000000 if symbol else t.csb[0], ulCodePageRange2=0, usDefaultChar=0, usBreakChar=0x20, usMaxContext=1)
    for name, v in zip(("bFamilyType", "bSerifStyle", "bWeight", "bProportion", "bContrast", "bStrokeVariation", "bArmStyle", "bLetterForm", "bMidline", "bXHeight"), t.panose):
        setattr(fb.font["OS/2"].panose, name, v)
    fb.font["OS/2"].usFirstCharIndex, fb.font["OS/2"].usLastCharIndex = min(cmap), max(cmap)
    fb.setupPost(keepGlyphNames=False, underlinePosition=t.under[1], underlineThickness=t.under[0])
    if symbol:
        for st in fb.font["cmap"].tables:
            if (st.platformID, st.platEncID) == (3, 1):
                st.platEncID = 0
        fb.font["cmap"].tables = [st for st in fb.font["cmap"].tables if st.platformID == 3]
    v = newTable("VDMX")
    v.version, v.numRatios, v.numRecs = 1, 1, 1
    v.ratRanges = [{"bCharSet": 1, "xRatio": 0, "yStartRatio": 0, "yEndRatio": 0, "groupIndex": 0}]
    v.groups = [{i + 1: (a, -d) for i, (a, d) in enumerate(t.heights)}]
    fb.font["VDMX"] = v
    path = os.path.join(OUT, {"Wingdings": "wingding", "Webdings": "webdings"}.get(family, ps) + ".ttf")
    fb.font.save(path)
    print(f"{ps}: {len(cmap)} characters, {len(missing)} missing: {' '.join(f'{c:X}' for c in missing[:60])}; {os.path.getsize(path) // 1024} KB")
    return missing


def emoji():
    """Noto Emoji at its normal weight under another name. Only Wine gets it: Linux apps have color emoji."""
    font = instantiateVariableFont(TTFont(os.path.join(FONTS, "NotoEmoji.ttf")), {"wght": 400})
    del font["STAT"]
    names = font["name"]
    names.names = [n for n in names.names if n.nameID < 16]
    for i, value in {1: "NeoDesk Emoji", 2: "Regular", 3: "NeoDesk Emoji 1.0", 4: "NeoDesk Emoji", 6: "NeoDeskEmoji"}.items():
        names.setName(value, i, 3, 1, 0x409)
    os.makedirs(os.path.join(OUT, "wine"), exist_ok=True)
    font.save(os.path.join(OUT, "wine", "NeoDeskEmoji.ttf"))
    print(f"NeoDeskEmoji: {len(font.getBestCmap())} characters")


if __name__ == "__main__":
    emoji()
    dings = json.load(open(os.path.join(HERE, "map", "dings.json"), encoding="utf-8"))
    NOTO = "Shapes from the Noto fonts, Copyright 2022 The Noto Project Authors"
    for win, family in (("Wingdings", "Wingdings"), ("Wingdings 2", "NeoDesk Dings Two"), ("Wingdings 3", "NeoDesk Dings Three"), ("Webdings", "Webdings")):
        d = {int(k): v[0] for k, v in dings[win].items()}
        make(family, win, lambda c: character(d[c][0]) if d.get(c) and d[c][0] != 0x20 else None, True, NOTO, "SIL Open Font License 1.1")
    icons = Icons()
    for win, family in (("Segoe MDL2 Assets", "NeoDesk Icons"), ("Segoe Fluent Icons", "NeoDesk Fluent Icons")):
        names = icons.names[win]
        other = icons.names["Segoe Fluent Icons" if "MDL2" in win else "Segoe MDL2 Assets"]
        miss = make(family, win, lambda c: icons.shape(names.get(c) or other.get(c) or icons.old.get(c)) if (names.get(c) or other.get(c) or icons.old.get(c)) else None, False,
                    "Shapes from Fluent UI System Icons, Copyright (c) 2020 Microsoft Corporation, and from the Noto fonts", "MIT License; SIL Open Font License 1.1")
        print("   documented but not made:", " ".join(f"{c:X}:{names[c]}" for c in miss if c in names)[:3000])
    print("unknown:", sorted(icons.unknown))
