"""Stand-in fonts for the names Windows apps ask for.

Every font is made from a free font. What it takes over from Windows is only what GDI reports to any program:
the width of each character, line heights, the height of a few letters, the slant, underline values, and the
character set flags (measured/, by the programs in measure/). Outlines come from the free font, fitted to those widths and heights.

  build.py [name part]...      builds all fonts, or those whose name contains one of the parts, into out/
"""
import bisect, lzma, math, os, re, sys, tempfile, unicodedata
from concurrent.futures import ProcessPoolExecutor
from fontTools.ttLib import TTFont, newTable
from fontTools.ttLib.tables._g_l_y_f import Glyph, GlyphCoordinates
from fontTools.ttLib.tables.ttProgram import Program
from fontTools.varLib.instancer import instantiateVariableFont
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from styles import STYLES

HERE = os.path.dirname(os.path.abspath(__file__))
# Where to read the free fonts from and where to put the new ones
FONTS, OUT = os.environ.get("FONT_SOURCES", os.path.join(HERE, "fonts")), os.environ.get("FONT_OUT", os.path.join(HERE, "out"))

# If two files have the same font, Windows and Wine take the newer one: this has to be higher than that of the fonts which
# NeoDesk had up to 0.2.12 (at most 3.0).
VERSION = "4.000"
HEAD = {"fontRevision": float(VERSION), "created": 3850000000, "modified": 3850000000}


def measured(name):
    return lzma.open(os.path.join(HERE, "measured", name + ".txt.xz"), "rt", encoding="utf-8", newline="\n")


# The TeX Gyre fonts name their license only in the files that come with them
GUST = {13: "GUST Font License 1.0", 14: "https://www.gust.org.pl/fonts/licenses/GUST-FONT-LICENSE.txt"}


def notice(names, n):
    """Copyright (0), license (13) or license address (14) of a free font."""
    return str(names.getDebugName(n) or (GUST.get(n, "") if "TeX Gyre" in str(names.getDebugName(0)) else "")).strip()


# Characters that look the same: a font with one of them has both
SAME = {0xB5: 0x3BC, 0x3BC: 0xB5, 0x2126: 0x3A9, 0x2206: 0x394}
ALWAYS = {0x20, 0xA0, 0x25CC}
# Scripts whose letters join, change or stack need the layout tables of their own fonts. They stay with the Noto fonts
# that are linked to every font. (first, last)
SHAPED = [(0x0600, 0x08FF), (0x0900, 0x109F), (0x1200, 0x139F), (0x1680, 0x1C7F), (0xA4D0, 0xA4FF), (0xA500, 0xA63F), (0xA6A0, 0xA6FF),
          (0xA800, 0xAAFF), (0xABC0, 0xABFF), (0xFB50, 0xFDFF), (0xFE70, 0xFEFE), (0x10000, 0x1CFFF), (0x3000, 0x9FFF), (0xAC00, 0xD7FF)]
FILL = set("/\\_-\u00ad\u2010\u2011\u2012\u2013\u2014\u2015\u2212\u203e\u00af\u2017=+")
SERIF_I = set("IІ\u0399\u04c0")


class Target:
    """What GDI reports about one style of a Windows font."""

    first, second, pairs, joins, strokes, steps, missing = None, None, None, None, None, None, None

    @classmethod
    def load(cls):
        cls.first, cls.second = {}, {}
        for line in measured("metrics"):
            p = line.rstrip("\n").split("|")
            cls.first[(p[0], int(p[1]), int(p[2]))] = p
        for line in measured("letters"):
            p = line.rstrip("\n").split("|", 16)
            if len(p) == 17:
                cls.second[(p[0], int(p[1]), int(p[2]))] = p
        cls.pairs, cls.joins, cls.strokes, cls.steps = {}, {}, {}, {}
        for line in measured("sizes"):
            f, w, i, size, rest = line.rstrip("\n").split("|")
            cls.steps.setdefault((f, int(w), int(i)), {})[int(size)] = {int(a, 16): int(b) for a, b in (x.split(":") for x in rest.split())}
        for line in measured("strokes"):
            f, w, i, rest = line.rstrip("\n").split("|")
            cls.strokes[(f, int(w), int(i))] = {x[0]: tuple(int(v) / 1000 for v in x[2:].split(",")) for x in rest.split()}
        for line in measured("kerning"):
            f, w, i, _, _, rest = line.rstrip("\n").split("|")
            cls.pairs[(f, int(w), int(i))] = {(int(a, 16), int(b, 16)): int(k) for a, b, k in (x.split(",") for x in rest.split())}
        for line in measured("joined"):
            f, w, i, rest = line.rstrip("\n").split("|")
            got = [x.split(",") for x in rest.split()][:9]
            cls.joins[(f, int(w), int(i))] = {t: int(x[1]) for t, x in zip(("fi", "fl", "ff", "ffi", "ffl", "tt", "ti", "ft", "Th"), got) if int(x[0]) == 1 and x[2][:1] == "0"}

        cls.missing = {}
        for line in measured("missing"):
            f, w, i, rest = line.rstrip("\n").split("|")
            cls.missing[(f, int(w), int(i))] = tuple(map(int, rest.split()))

    def __init__(self, family, weight, italic):
        if Target.first is None:
            Target.load()
        p, q = Target.first[(family, weight, italic)], Target.second[(family, weight, italic)]
        self.kerning, self.ligatures = Target.pairs.get((family, weight, italic), {}), Target.joins.get((family, weight, italic), {})
        num = lambda s: [int(x) for x in s.split()]
        got = Target.strokes[(family, weight, italic)]
        self.sizes = Target.steps.get((family, weight, italic), {})
        # upright and level strokes, as part of the em
        self.upright, self.level = got["l"][0], got["H"][1]
        self.name, self.weight, self.italic, self.em = family, weight, italic, int(p[4])
        self.typo, self.win, self.mac, self.under, self.strike = num(p[5]), num(p[6]), num(p[7]), num(p[8]), num(p[9])
        self.heights = [tuple(map(int, x.split(","))) for x in p[12].split()]
        self.widths = {int(a, 16): int(b) for a, b in (x.split(":") for x in p[13].split())}
        self.angle = int(q[4]) / 10
        self.average, self.largest = int(q[5]), int(q[6])
        self.first_char, self.last_char, self.default_char, self.break_char = (int(x, 16) for x in q[7:11])
        self.panose = num(q[13])
        self.usb = [int(x, 16) for x in q[14].split()]
        self.csb = [int(x, 16) for x in q[15].split()]
        # what it shows for a character that it doesn't have: advance, left and upper edge, width, height
        self.absent = Target.missing[(family, weight, italic)]
        self.box = {m[0]: tuple(int(x) for x in m[2:].split(",")) for m in q[16].split(" ") if len(m) > 2}

    def top(self, ch):
        return self.box[ch][1]

    def bottom(self, ch):
        return self.box[ch][1] - self.box[ch][3]

    def absent_glyph(self, scale):
        """An empty frame where Windows shows something for a character that the font doesn't have, and its advance."""
        advance, x, y, w, h = (v * scale for v in self.absent)
        g = Glyph()
        g.numberOfContours = 0
        if w and h:
            upright = Target.missing.get((self.name, self.weight, 0), self.absent)[3] * scale
            lean = w - upright if self.italic and w > 1.02 * upright else 0
            edge = 0.09 * min(w - lean, h)
            corners = [(0, 0), (0, h), (w - lean, h), (w - lean, 0)]
            inner = [(edge, edge), (w - lean - edge, edge), (w - lean - edge, h - edge), (edge, h - edge)]
            g.numberOfContours, g.endPtsOfContours, g.flags = 2, [3, 7], bytearray([1] * 8)
            g.coordinates = GlyphCoordinates([(round(x + a + lean * b / h), round(y - h + b)) for a, b in corners + inner])
            g.program = Program()
            g.program.fromBytecode(b"")
        return g, round(advance)


class Source:
    """One free font at one place of its design space, with plain outlines and the anchors of its marks."""

    def __init__(self, path, axes=None):
        f = TTFont(os.path.join(FONTS, path))
        if "fvar" in f:
            loc = {a.axisTag: a.defaultValue for a in f["fvar"].axes}
            loc.update(axes or {})
            f = instantiateVariableFont(f, loc, inplace=True, updateFontNames=False)
        self.font, self.em, self.cmap = f, f["head"].unitsPerEm, f.getBestCmap()
        self.set, self.cache = f.getGlyphSet(), {}
        self.angle = float(f["post"].italicAngle)
        self.read_marks()

    def outline(self, name):
        """The glyph as a list of contours (points, flags), straight from the font, without references."""
        if name not in self.cache:
            rec = DecomposingRecordingPen(self.set)
            self.set[name].draw(rec)
            pen = TTGlyphPen(None)
            out = Cu2QuPen(pen, self.em / 2000, reverse_direction="CFF " in self.font) if "CFF " in self.font else pen
            rec.replay(out)
            g = pen.glyph(dropImpliedOnCurves=False)
            pts = [(float(x), float(y)) for x, y in g.coordinates] if g.numberOfContours else []
            self.cache[name] = (self.set[name].width, pts, list(g.flags) if pts else [], list(g.endPtsOfContours) if pts else [])
        return self.cache[name]

    def stem(self, ch="l", at=0.5):
        """How thick the first upright of a letter is, on a level line at this part of its height."""
        _, pts, flags, ends = self.outline(self.cmap[ord(ch)])
        lo, hi = min(p[1] for p in pts), max(p[1] for p in pts)
        xs = crossings(pts, flags, ends, lo + (hi - lo) * at)
        return xs[1] - xs[0]

    def bar(self, ch="H"):
        """How thick the level stroke of a letter is, on an upright line through its middle."""
        _, pts, flags, ends = self.outline(self.cmap[ord(ch)])
        lo, hi = min(p[0] for p in pts), max(p[0] for p in pts)
        ys = crossings([(y, x) for x, y in pts], flags, ends, (lo + hi) / 2)
        return ys[1] - ys[0]

    def box(self, ch):
        name = self.cmap.get(ord(ch))
        if name is None:
            return None
        pts = self.outline(name)[1]
        # Bounds of the points on the outline; curves of letters used here have their extremes on points.
        return min(p[0] for p in pts), min(p[1] for p in pts), max(p[0] for p in pts), max(p[1] for p in pts)

    def read_marks(self):
        """bases[glyph] = {class: (x, y)}, marks[glyph] = [(class, (x, y))], on marks: stacks[glyph] = {class: (x, y)}."""
        self.bases, self.marks, self.stacks = {}, {}, {}
        if "GPOS" not in self.font:
            return
        table = self.font["GPOS"].table
        if not table.LookupList or not table.FeatureList:
            return
        use = {i for r in table.FeatureList.FeatureRecord if r.FeatureTag in ("mark", "mkmk") for i in r.Feature.LookupListIndex}
        for n in sorted(use):
            for st in table.LookupList.Lookup[n].SubTable:
                st = getattr(st, "ExtSubTable", st)
                if st.LookupType not in (4, 6):
                    continue
                mark_cov, marks = (st.MarkCoverage, st.MarkArray) if st.LookupType == 4 else (st.Mark1Coverage, st.Mark1Array)
                key = lambda c: (n, id(st), c)
                for g, r in zip(mark_cov.glyphs, marks.MarkRecord):
                    if r.MarkAnchor:
                        self.marks.setdefault(g, []).append((key(r.Class), (r.MarkAnchor.XCoordinate, r.MarkAnchor.YCoordinate)))
                if st.LookupType == 4:
                    pairs, dest = [(g, r.BaseAnchor) for g, r in zip(st.BaseCoverage.glyphs, st.BaseArray.BaseRecord)], self.bases
                else:
                    pairs, dest = [(g, r.Mark2Anchor) for g, r in zip(st.Mark2Coverage.glyphs, st.Mark2Array.Mark2Record)], self.stacks
                for g, anchors in pairs:
                    for c, a in enumerate(anchors):
                        if a:
                            dest.setdefault(g, {})[key(c)] = (a.XCoordinate, a.YCoordinate)


def crossings(pts, flags, ends, y):
    """Where a level line meets an outline."""
    y += 0.137
    xs, start = [], 0
    for end in ends:
        c = [(pts[i], flags[i] & 1) for i in range(start, end + 1)]
        start = end + 1
        full = []
        for (p, on), (q, on2) in zip(c, c[1:] + c[:1]):
            full.append((p, on))
            if not on and not on2:
                full.append((((p[0] + q[0]) / 2, (p[1] + q[1]) / 2), 1))
        while full and not full[0][1]:
            full.append(full.pop(0))
        full.append(full[0])
        line, i = [full[0][0]], 1
        while i < len(full):
            if full[i][1]:
                line.append(full[i][0])
                i += 1
            else:
                a, b, d = line[-1], full[i][0], full[i + 1][0]
                line += [((1 - t) ** 2 * a[0] + 2 * t * (1 - t) * b[0] + t * t * d[0], (1 - t) ** 2 * a[1] + 2 * t * (1 - t) * b[1] + t * t * d[1]) for t in (k / 12 for k in range(1, 13))]
                i += 2
        for (x0, y0), (x1, y1) in zip(line, line[1:]):
            if (y0 <= y) != (y1 <= y):
                xs.append(x0 + (y - y0) * (x1 - x0) / (y1 - y0))
    return sorted(xs)


def letters_box(src):
    return {c: src.box(c) for c in "xHdpl0"}


def fit_axes(path, target, fixed, want):
    """The weight and width of a variable font at which its letters are as wide as wanted and its stems `want` thick."""
    probe = TTFont(os.path.join(FONTS, path), lazy=True)
    if "fvar" not in probe:
        return {}
    axes = {a.axisTag: (a.minValue, a.maxValue) for a in probe["fvar"].axes}
    loc = dict(fixed)
    text = [c for c in map(ord, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789") if c in target.widths and c in probe.getBestCmap()]
    if len(text) < 40:  # a font of another script: the usual weight
        return {**({"wdth": 100} if "wdth" in axes else {}), **({"wght": min(max(target.weight, axes["wght"][0]), axes["wght"][1])} if "wght" in axes else {}), **loc}
    from fontTools import subset

    def small():
        f = TTFont(os.path.join(FONTS, path))
        o = subset.Options(layout_features=[], hinting=False, notdef_outline=True)
        s = subset.Subsetter(o)
        s.populate(unicodes=text)
        s.subset(f)
        tmp = os.path.join(tempfile.gettempdir(), f"{os.getpid()}-probe.ttf")
        f.save(tmp)
        return tmp

    tmp = small()

    def state(l):
        s = Source(tmp, l)
        k = target.top("x") / s.box("x")[3]
        cm = s.cmap
        ratio = sorted(target.widths[c] / (s.set[cm[c]].width * k) for c in text if c in cm)
        kx = ratio[len(ratio) // 2]
        return kx, s.stem() * k * kx

    for _ in range(2):
        if "wdth" in axes and "wdth" not in fixed:
            lo, hi = axes["wdth"]
            for _ in range(7):
                mid = (lo + hi) / 2
                if state({**loc, "wdth": mid})[0] > 1:
                    lo = mid
                else:
                    hi = mid
            loc["wdth"] = round(mid, 1)
        if "wght" in axes and "wght" not in fixed:
            lo, hi = axes["wght"]
            for _ in range(8):
                mid = (lo + hi) / 2
                if state({**loc, "wght": mid})[1] < want:
                    lo = mid
                else:
                    hi = mid
            loc["wght"] = round(mid)
    os.remove(tmp)
    return loc


def grow(pts, ends, dx, dy):
    """Moves the edges of an outline apart: upright strokes get dx thicker, level ones dy. (Outer contours run clockwise.)"""
    if abs(dx) < 0.5 and abs(dy) < 0.5:
        return pts
    out, start = list(pts), 0
    for end in ends:
        ring = pts[start:end + 1]
        n = len(ring)
        for i in range(n):
            x, y = ring[i]
            a = next((ring[(i - k) % n] for k in range(1, n) if ring[(i - k) % n] != ring[i]), None)
            b = next((ring[(i + k) % n] for k in range(1, n) if ring[(i + k) % n] != ring[i]), None)
            if a is None or b is None:
                continue
            ia, ib = math.hypot(x - a[0], y - a[1]), math.hypot(b[0] - x, b[1] - y)
            ux, uy, vx, vy = (x - a[0]) / ia, (y - a[1]) / ia, (b[0] - x) / ib, (b[1] - y) / ib
            # normals to the left of the direction point outward on a clockwise outline
            nx, ny, d = -(uy + vy), ux + vx, 1 + ux * vx + uy * vy
            if d < 0.12:  # a very sharp corner keeps its place
                continue
            d = max(d, 0.4)
            out[start + i] = (x + nx / d * dx / 2, y + ny / d * dy / 2)
        start = end + 1
    return out


def gap(pts, ends):
    """The smallest space between parts that lie above each other, such as the dot and the stem of an i."""
    spans, start = [], 0
    for end in ends:
        ys = [p[1] for p in pts[start:end + 1]]
        spans.append((min(ys), max(ys)))
        start = end + 1
    spans.sort()
    top, best = None, 1e9
    for lo, hi in spans:
        if top is not None and lo > top:
            best = min(best, lo - top)
        top = hi if top is None else max(top, hi)
    return best


class Fit:
    """How a glyph of a source goes into the new font."""

    def __init__(self, src, target, em, keep):
        self.src, self.target, self.em, self.keep, self.even = src, target, em, keep, {}
        t = em / target.em
        s = letters_box(src)
        self.symbols = s["x"] is None or s["H"] is None or s["p"] is None
        if self.symbols:  # a font of pictures: scaled evenly, each to its width
            self.unit = em / src.em
            self.kx = self.ky_x = self.ky_h = self.unit
            self.low, self.shear, self.notes, self.stem, self.dx, self.dy = [], 0.0, [], None, 0.0, 0.0
            self.middle = target.top("H") * t / 2
            return
        self.unit = em / src.em
        x, h = s["x"], s["H"]
        d, p = s["d"], s["p"]
        k = lambda want, have: want * t / have if have else self.unit
        self.ky_x, self.ky_h = k(target.top("x"), x[3]), k(target.top("H"), h[3])
        # Heights of small letters: base line, x-height, ascender, descender are all brought to their places.
        self.low = [(p[1], target.bottom("p") * t), (0.0, 0.0), (x[3], target.top("x") * t), (d[3], target.top("d") * t)]
        self.shear = math.tan(math.radians(-target.angle)) - math.tan(math.radians(-src.angle)) if not keep else 0.0
        if abs(self.shear) < 0.02:
            self.shear = 0.0
        text = [c for c in range(0x21, 0x250) if c in target.widths and c in src.cmap and unicodedata.category(chr(c))[0] == "L"]
        ratio = sorted(target.widths[c] * t / max(src.set[src.cmap[c]].width, 1) for c in text)
        self.kx = ratio[len(ratio) // 2] if ratio else self.unit
        self.notes = []
        self.stem = src.stem() if 0x6C in src.cmap else None
        self.dx = self.dy = 0.0
        if not keep and self.stem:
            self.dx = target.upright * em - self.stem * self.kx
            self.dy = target.level * em - src.bar() * self.ky_h
            limit = 0.045 * em
            self.dx, self.dy = max(-limit, min(self.dx, limit)), max(-limit, min(self.dy, limit))

    def thicken(self, ch, k):
        """What the strokes of a character lack after it was made k wide."""
        cat = unicodedata.category(chr(ch))
        if self.keep or not self.stem or cat in ("Mn", "Me") or 0x2500 <= ch <= 0x25FF or chr(ch) in FILL:
            return 0.0, 0.0
        return self.dx + self.stem * (self.kx - k), self.dy

    def vertical(self, ch):
        if self.symbols:
            pts = self.src.outline(self.src.cmap[ch])[1]
            ys = [p[1] for p in pts] or [0]
            k, half = self.even.get(ch, self.unit), (min(ys) + max(ys)) / 2
            return lambda y: self.middle + (y - half) * k
        if ch is not None and 0x2500 <= ch <= 0x259F:
            pts = self.src.outline(self.src.cmap[0x2502 if ch < 0x2580 else 0x2588])[1] if (0x2502 if ch < 0x2580 else 0x2588) in self.src.cmap else []
            if pts:
                a, b = min(p[1] for p in pts), max(p[1] for p in pts)
                top, low = self.target.win[0] * self.em / self.target.em, -self.target.win[1] * self.em / self.target.em
                return lambda y: low + (y - a) * (top - low) / (b - a)
        if self.keep:
            return lambda y: y * self.unit
        cat = unicodedata.category(chr(ch)) if ch is not None else "Ll"
        old_digit = ch is not None and 0x30 <= ch <= 0x39 and self.src.box("0")[3] < 0.95 * self.src.box("H")[3]
        if cat in ("Ll", "Mn", "Lm") or old_digit:
            pts = self.low
            xs, ys = [p[0] for p in pts], [p[1] for p in pts]

            def f(y):
                i = min(max(bisect.bisect_right(xs, y) - 1, 0), len(xs) - 2)
                return ys[i] + (y - xs[i]) * (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i])

            return f
        k = self.ky_h
        if cat == "Nd":
            zero = self.src.box("0")
            if zero and ch < 0x100:
                k = self.target.top("0") * self.em / self.target.em / zero[3]
        return lambda y: y * k

    def place(self, ch, width):
        """(horizontal scale, shift, advance) for a character that must be `width` wide."""
        adv = self.src.set[self.src.cmap[ch]].width
        if self.symbols:
            pts = self.src.outline(self.src.cmap[ch])[1]
            ink = (max(p[0] for p in pts) - min(p[0] for p in pts)) if pts else 0
            k = min(max(width / adv, 0.4 * self.unit), 1.6 * self.unit) if width and adv else self.unit
            if width and ink * k > width:
                k = width / ink
            self.even[ch] = k
            return k, (width - adv * k) / 2 if width else 0.0, width if width is not None else adv * k
        mark = unicodedata.category(chr(ch)) in ("Mn", "Me")
        if width is None:
            return self.kx, 0.0, adv * self.kx
        if mark or adv == 0 or width == 0:
            shift = 0.0 if (adv == 0) == (width == 0) else (width - adv * self.kx if width == 0 else 0.0)
            return self.kx, shift, width
        want = width / adv
        if (0x2500 <= ch <= 0x259F or chr(ch) in FILL) and 0.4 < want / self.kx < 2.5:
            return want, 0.0, width
        if self.keep:
            if abs(width - adv * self.unit) <= 0.5 * max(self.unit, 1):
                return self.unit, 0.0, width
            base, lo, hi = self.unit, 0.9, 1.1
        else:
            base, lo, hi = self.kx, 0.86, 1.16
        k = min(max(want, base * lo), base * hi)
        ink = [p[0] for p in self.src.outline(self.src.cmap[ch])[1]]
        if k > want and ink and min(ink) >= -0.02 * adv and max(ink) <= 1.02 * adv:
            # Stays wider than its place: at least it must not run into its neighbors.
            k = max(want, min(k, 0.94 * width / (max(ink) - min(ink))))
        if abs(k - want) > 1e-6:
            self.notes.append((chr(ch), round(want / base, 2)))
        if k > want and ink:
            return k, (width - (min(ink) + max(ink)) * k) / 2, width
        return k, (width - adv * k) / 2, width


def swap(src, tag, chars, lang=None):
    """Takes other shapes for some characters, which the font offers under a feature (of a language)."""
    if "GSUB" not in src.font or not src.font["GSUB"].table.FeatureList:
        return
    g = src.font["GSUB"].table
    use = range(len(g.FeatureList.FeatureRecord))
    if lang:
        use = [i for sr in g.ScriptList.ScriptRecord for l in sr.Script.LangSysRecord if l.LangSysTag == lang for i in l.LangSys.FeatureIndex]
    for i in sorted({n for f in use if g.FeatureList.FeatureRecord[f].FeatureTag == tag for n in g.FeatureList.FeatureRecord[f].Feature.LookupListIndex}):
        for st in g.LookupList.Lookup[i].SubTable:
            st = getattr(st, "ExtSubTable", st)
            for c in chars:
                if c in src.cmap:
                    src.cmap[c] = getattr(st, "mapping", {}).get(src.cmap[c], src.cmap[c])


def serif_i(src, target, fit):
    """Gives the capital I its level strokes, as in Tahoma and Verdana, so that it is as wide as apps expect and not mistaken for an l."""
    t = fit.em / target.em
    _, pts, _, ends = src.outline(src.cmap[ord("I")])
    assert len(pts) == 4, "the I is not a plain bar"
    height, thick = max(p[1] for p in pts), src.bar()
    slant = math.tan(math.radians(-src.angle))
    low = sorted(p[0] for p in pts if p[1] < height / 2)
    stem = low[1] - low[0]
    half = target.box["I"][2] * t / fit.kx / 2
    if target.angle:
        half -= height * slant / 2
    for ch, name in src.cmap.items():
        base = unicodedata.normalize("NFD", chr(ch))[0]
        if base not in SERIF_I and ch not in (0x4A, 0x408):
            continue
        adv, p, flags, ends = src.outline(name)
        new_p, new_f, new_e, start = [], [], [], 0
        for end in ends:
            c, f = p[start:end + 1], flags[start:end + 1]
            start = end + 1
            foot = sorted(x for x, y in c if y == 0)
            if base in SERIF_I and len(c) == 4 and max(y for _, y in c) == height and len(foot) == 2 and abs(foot[1] - foot[0] - stem) < 3:
                m = (foot[0] + foot[1]) / 2
                shape = [(-half, 0), (-half, thick), (-stem / 2, thick), (-stem / 2, height - thick), (-half, height - thick), (-half, height),
                         (half, height), (half, height - thick), (stem / 2, height - thick), (stem / 2, thick), (half, thick), (half, 0)]
                c = [(m + x + y * slant, y) for x, y in shape]
                f = [1] * len(c)
            new_p += c
            new_f += f
            new_e.append(len(new_p) - 1)
        if ch in (0x4A, 0x408):
            right = max(x - y * slant for x, y in p)
            left = right - stem - 0.45 * (2 * half - stem)
            bar = [(left, height - thick), (left, height), (right - stem / 2, height), (right - stem / 2, height - thick)]
            new_p += [(x + y * slant, y) for x, y in bar]
            new_f += [1] * 4
            new_e.append(len(new_p) - 1)
        src.cache[name] = (adv, new_p, new_f, new_e)


def build(job):
    fam, sty, win, sources, opt = job["family"], job["style"], job["win"], job["sources"], job
    target = Target(*win)
    em = opt.get("em") or (target.em if target.em >= 1000 else 2048)
    t = em / target.em
    chars = set(target.widths) | ALWAYS
    chars = {c for c in chars if not any(a <= c <= b for a, b in SHAPED)}
    fits, log = [], []
    for n, s in enumerate(sources):
        path, axes = (s, {}) if isinstance(s, str) else s
        axes = dict(axes)
        keep = axes.pop("keep", False)
        if not keep:
            axes = fit_axes(path, target, axes, target.upright * target.em)
        src = Source(path, axes)
        src.cmap.update({a: src.cmap[c] for a, c in SAME.items() if a not in src.cmap and c in src.cmap})
        swap(src, "locl", range(0x400, 0x530), "RUS ")
        if n == 0 and src.box("0") and src.box("H"):
            # Old style digits: the zero is hardly higher than an x.
            old = lambda zero, x, cap: (zero - x) / (cap - x) < 0.45
            low, mine = old(target.top("0"), target.top("x"), target.top("H")) and not opt.get("lining"), old(src.box("0")[3], src.box("x")[3], src.box("H")[3])
            if low != mine:
                swap(src, "onum" if low else "lnum", range(0x30, 0x3A))
        fits.append(Fit(src, target, em, keep))
        if n == 0 and opt.get("serif_i"):
            serif_i(src, target, fits[0])
        log.append(f"{os.path.basename(path)}{axes or ''}{' as it is' if keep else ''}")

    order, glyphs, hmtx, cmap, where = [".notdef"], {}, {}, {}, {}
    taken = {}
    count = [0] * len(fits)

    def add(fit, ch, name, width):
        adv, pts, flags, ends = fit.src.outline(fit.src.cmap[ch])
        kx, dx, new = fit.place(ch, width)
        fy = fit.vertical(ch)
        move = lambda x, y: (x * kx + dx + fit.shear * fy(y), fy(y))
        gx, gy = fit.thicken(ch, kx)
        if gy > 0:
            gy = min(gy, 0.25 * gap(pts, ends) * fit.ky_h)
        g = Glyph()
        if pts:
            g.numberOfContours = len(ends)
            g.endPtsOfContours = list(ends)
            g.flags = bytearray(flags)
            placed = grow([move(*p) for p in pts], ends, gx, gy)
            if gy:
                # Level strokes grow inside the letter: its height stays.
                old, new_y = [move(*p)[1] for p in pts], [p[1] for p in placed]
                a, b, c, d = min(old), max(old), min(new_y), max(new_y)
                if d - c > 1 and b - a > 3 * abs(gy):
                    placed = [(x, a + (y - c) * (b - a) / (d - c)) for x, y in placed]
            g.coordinates = GlyphCoordinates([(round(a), round(b)) for a, b in placed])
            g.program = Program()
            g.program.fromBytecode(b"")
        else:
            g.numberOfContours = 0
        glyphs[name], hmtx[name], where[name] = g, round(new), (fit, fit.src.cmap[ch], move)
        order.append(name)

    for ch in sorted(chars):
        n = next((i for i, f in enumerate(fits) if ch in f.src.cmap), None)
        if n is None:
            continue
        w = target.widths.get(ch)
        key = (n, fits[n].src.cmap[ch], w)
        if key in taken:
            cmap[ch] = taken[key]
            continue
        name = f"uni{ch:04X}"
        add(fits[n], ch, name, None if w is None else w * t)
        cmap[ch] = taken[key] = name
        count[n] += 1

    glyphs[".notdef"], hmtx[".notdef"] = target.absent_glyph(t)

    out = TTFont(sfntVersion="\0\1\0\0")
    out.setGlyphOrder(order)
    from fontTools.fontBuilder import FontBuilder

    fb = FontBuilder(font=out)
    fb.unitsPerEm = em
    r = lambda v: round(v * t)
    bold, italic = sty in ("Bold", "Bold Italic"), "Italic" in sty
    fb.setupHead(unitsPerEm=em, **HEAD, macStyle=bold | italic << 1, flags=0b11001)
    fb.isTTF = True
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyphs)
    gl = out["glyf"]
    fb.setupHorizontalMetrics({n: (hmtx[n], getattr(gl[n], "xMin", 0) if gl[n].numberOfContours else 0) for n in order})
    fb.setupHorizontalHeader(ascent=r(target.mac[0]), descent=r(target.mac[1]), lineGap=0)
    full = fam if sty == "Regular" else f"{fam} {sty}"
    ps = full.replace(" ", "")
    # The notices of every font that gave letters
    said = lambda n: "; ".join(dict.fromkeys(v for f, k in zip(fits, count) if k and (v := notice(f.src.font["name"], n))))
    names = {0: said(0), 1: fam, 2: sty, 3: "NeoDesk;" + ps, 4: full, 5: f"Version {VERSION}", 6: ps, 10: "Free font with the widths and line heights that Windows apps expect", 13: said(13), 14: said(14).split("; ")[0]}
    fb.setupNameTable({}, mac=False)
    for i, v in names.items():
        if v:
            out["name"].setName(v, i, 3, 1, 0x409)
    symbol = bool(target.csb and target.csb[0] >> 31)
    fb.setupOS2(
        version=4, usWeightClass=min(max(target.weight, 1), 999), usWidthClass=opt.get("width_class", 5),
        fsType=0, xAvgCharWidth=r(target.average),
        sTypoAscender=r(target.typo[0]), sTypoDescender=r(target.typo[1]), sTypoLineGap=r(target.typo[2]),
        usWinAscent=r(target.win[0]), usWinDescent=r(target.win[1]),
        yStrikeoutSize=r(target.strike[0]), yStrikeoutPosition=r(target.strike[1]),
        sxHeight=r(target.top("x")), sCapHeight=r(target.top("H")),
        fsSelection=(italic | bold << 5) or 0x40, achVendID="NEOD",
        ulCodePageRange1=target.csb[0], ulCodePageRange2=target.csb[1],
        usDefaultChar=0, usBreakChar=0x20, usMaxContext=2,
    )
    o = out["OS/2"]
    p = o.panose
    for name, v in zip(("bFamilyType", "bSerifStyle", "bWeight", "bProportion", "bContrast", "bStrokeVariation", "bArmStyle", "bLetterForm", "bMidline", "bXHeight"), target.panose):
        setattr(p, name, v)
    o.recalcUnicodeRanges(out)
    # GDI answers which character sets a font has from these flags. A script of the original that is not in this font is left out.
    have = set(cmap)
    need = {0: 0x41, 1: 0x159, 2: 0x431, 3: 0x3B1, 4: 0x11F, 5: 0x5D0, 6: 0x627, 7: 0x105, 8: 0x1EA1, 16: 0xE01, 17: 0x3042, 18: 0x4E00, 19: 0xAC00, 20: 0x4E00, 21: 0xAC00}
    one = target.csb[0]
    for bit, c in need.items():
        if one >> bit & 1 and c not in have:
            one &= ~(1 << bit)
    o.ulCodePageRange1 = one | (0 if symbol else one & 1 or 1)
    fixed = len({hmtx[cmap[c]] for c in range(0x21, 0x7F) if c in cmap}) == 1
    # post holds the middle of the line, GDI reports its upper edge (measured: position in the table is the upper edge plus nothing)
    fb.setupPost(keepGlyphNames=False, italicAngle=target.angle, underlinePosition=r(target.under[1]), underlineThickness=r(target.under[0]), isFixedPitch=int(fixed))
    fb.setupMaxp()
    fea = marks_feature(order, cmap, where)
    if fea:
        addOpenTypeFeaturesFromString(out, fea, tables=["GPOS", "GDEF"])
    joined = add_ligatures(out, target, cmap, fits[0])
    fea = compose_feature(cmap, joined)
    if fea:
        addOpenTypeFeaturesFromString(out, fea, tables=["GSUB"])
    add_kerning(out, target, cmap, t)
    v = newTable("VDMX")
    v.version, v.numRatios, v.numRecs = 1, 1, 1
    v.ratRanges = [{"bCharSet": 1, "xRatio": 0, "yStartRatio": 0, "yEndRatio": 0, "groupIndex": 0}]
    v.groups = [{i + 1: (a, -d) for i, (a, d) in enumerate(target.heights)}]
    gasp = newTable("gasp")
    gasp.version, gasp.gaspRange = 1, {0xFFFF: 15}
    path = os.path.join(OUT, opt.get("file", ps) + ".ttf")
    out.save(path)
    hint(path, symbol)
    out = TTFont(path)
    out["VDMX"], out["gasp"] = v, gasp
    add_sizes(out, target, out.getBestCmap())  # reading the file again gave the glyphs other names
    # GDI reports the width of this box as the largest character width. Only ever wider than the letters, never narrower.
    out.recalcBBoxes = False
    out["head"].xMax = max(out["head"].xMax, out["head"].xMin + r(target.largest))
    out.save(path)
    lost = sorted(chars - set(cmap) - ALWAYS)
    squeezed = [x for f in fits[:1] for x in f.notes if ord(x[0]) < 0x250]
    return (f"{ps:32} for {win[0]} {win[1]}{' italic' if win[2] else ''}: {len(cmap)} characters ({', '.join(f'{c} {l}' for c, l in zip(count, log))}), "
            f"missing {len(lost)}, width scale {fits[0].kx / fits[0].unit:.2f}, side space used {len(squeezed)}: {' '.join(f'{a}{b}' for a, b in squeezed[:12])}, {os.path.getsize(path) // 1024} KB")


LANGS = "".join(f"languagesystem {s} dflt;\n" for s in ("DFLT", "latn", "cyrl", "grek"))


def add_sizes(out, target, cmap):
    """The widths in whole pixels at sizes at which they are not the rounded design widths, or are rounded the other way."""
    order, em, table = out.getGlyphOrder(), out["head"].unitsPerEm, {}
    drawn = {c: out["hmtx"][n][0] for c, n in cmap.items()}
    for size in range(6, 65):
        scale, odd = ((size << 22) + em // 2) // em, target.sizes.get(size, {})
        # what FreeType makes of the design width
        plain = {c: ((w * scale + 0x8000 >> 16) + 32) >> 6 for c, w in drawn.items()}
        want = {c: odd.get(c, (2 * target.widths[c] * size + target.em) // (2 * target.em)) for c in cmap if c in target.widths}
        if any(plain[c] != w for c, w in want.items()):
            mine = {cmap[c]: w for c, w in (plain | want).items()}
            table[size] = {n: min(255, mine.get(n, int(out["hmtx"][n][0] * size / em + 0.5))) for n in order}
    if table:
        h = newTable("hdmx")
        h.hdmx = table
        out["hdmx"] = h


def hint(path, symbol):
    """Instructions that put level strokes on whole pixels, made by ttfautohint."""
    from ttfautohint import ttfautohint

    data = ttfautohint(in_buffer=open(path, "rb").read(), hinting_range_min=6, hinting_range_max=60, hinting_limit=200, increase_x_height=0,
                       default_script="latn", fallback_script="none", symbol=symbol, no_info=True, epoch=0)
    open(path, "wb").write(data)


def compose_feature(cmap, joined):
    """A letter and a mark become the letter with the mark where there is one; i and j lose their dot under a mark."""
    subs = []
    for ch, name in sorted(cmap.items()):
        d = unicodedata.normalize("NFD", chr(ch))
        if len(d) == 1 or unicodedata.normalize("NFC", d) != chr(ch):
            continue
        if all(ord(c) in cmap for c in d):
            subs.append((len(d), [cmap[ord(c)] for c in d], name))
        short = unicodedata.decomposition(chr(ch)).split()
        if len(d) > 2 and len(short) == 2 and all(int(c, 16) in cmap for c in short):
            subs.append((2, [cmap[int(c, 16)] for c in short], name))
    seen, lines = set(), []
    for n, parts, name in sorted(subs, key=lambda x: -x[0]):
        if tuple(parts) not in seen and name not in parts:
            seen.add(tuple(parts))
            lines.append(f"  sub {' '.join(chr(92) + p for p in parts)} by \\{name};")
    text = LANGS
    above = [cmap[c] for c in range(0x300, 0x315) if c in cmap]
    dotless = [(a, b) for a, b in ((0x69, 0x131), (0x6A, 0x237), (0x456, 0x131), (0x458, 0x237)) if a in cmap and b in cmap]
    if not lines and not joined:
        return ""
    text += "feature ccmp {\n lookup C {\n" + "\n".join(lines) + "\n } C;\n" if lines else ""
    if lines and above and dotless:
        text += " lookup D {\n" + "".join(f"  sub \\{cmap[a]}' [{' '.join(chr(92) + x for x in above)}] by \\{cmap[b]};\n" for a, b in dotless) + " } D;\n"
    text += "} ccmp;\n" if lines else ""
    if joined:
        text += "feature liga {\n" + "".join(f"  sub {' '.join(chr(92) + p for p in parts)} by \\{name};\n" for parts, name in sorted(joined, key=lambda x: -len(x[0]))) + "} liga;\n"
    return text


def add_ligatures(out, target, cmap, fit):
    """The groups Windows joins, where the font has them as characters."""
    made = []
    for text, code in (("ff", 0xFB00), ("fi", 0xFB01), ("fl", 0xFB02), ("ffi", 0xFB03), ("ffl", 0xFB04)):
        if text in target.ligatures and code in cmap and all(ord(c) in cmap for c in text):
            made.append(([cmap[ord(c)] for c in text], cmap[code]))
    return made


def add_kerning(out, target, cmap, t):
    """The pairs GDI reports, as a kern table for GDI and as classes in GPOS for everything else."""
    pairs = {}
    for (a, b), v in target.kerning.items():
        if a in cmap and b in cmap and round(v * t):
            pairs[(cmap[a], cmap[b])] = round(v * t)
    if not pairs:
        return
    from fontTools.ttLib.tables._k_e_r_n import KernTable_format_0
    from fontTools.otlLib import builder as ot
    from fontTools.ttLib.tables import otTables

    ids = {n: i for i, n in enumerate(out.getGlyphOrder())}
    rank = lambda p: max(ids[p[0]], ids[p[1]])
    k = newTable("kern")
    k.version, sub = 0, KernTable_format_0(apple=False)
    sub.coverage, sub.version, sub.tupleIndex = 1, 0, None
    sub.kernTable = dict(sorted(pairs.items(), key=lambda x: rank(x[0]))[:10900])
    k.kernTables = [sub]
    out["kern"] = k
    rows = {}
    for (a, b), v in pairs.items():
        rows.setdefault(a, {})[b] = v
    left = {}
    for a, r in rows.items():
        left.setdefault(tuple(sorted(r.items())), []).append(a)
    lefts = [(dict(r), tuple(sorted(names))) for r, names in left.items()]
    right = {}
    for b in {b for r in rows.values() for b in r}:
        right.setdefault(tuple(r.get(b, 0) for r, _ in lefts), []).append(b)
    matrix = {}
    for col, names in right.items():
        for (_, l), v in zip(lefts, col):
            if v:
                matrix[(l, tuple(sorted(names)))] = (ot.buildValue({"XAdvance": v}), None)
    st = ot.buildPairPosClassesSubtable(matrix, out.getReverseGlyphMap())
    look = ot.buildLookup([st])
    if "GPOS" not in out:
        addOpenTypeFeaturesFromString(out, LANGS + "feature mark { pos \\.notdef 0; } mark;", tables=["GPOS"])
        out["GPOS"].table.LookupList.Lookup.clear()
        out["GPOS"].table.FeatureList.FeatureRecord.clear()
        for sr in out["GPOS"].table.ScriptList.ScriptRecord:
            sr.Script.DefaultLangSys.FeatureIndex = []
    g = out["GPOS"].table
    g.LookupList.Lookup.append(look)
    g.LookupList.LookupCount = len(g.LookupList.Lookup)
    rec = otTables.FeatureRecord()
    rec.FeatureTag, rec.Feature = "kern", otTables.Feature()
    rec.Feature.FeatureParams, rec.Feature.LookupListIndex = None, [len(g.LookupList.Lookup) - 1]
    rec.Feature.LookupCount = 1
    g.FeatureList.FeatureRecord.insert(0, rec)
    for sr in g.ScriptList.ScriptRecord:
        for ls in [sr.Script.DefaultLangSys, *(r.LangSys for r in sr.Script.LangSysRecord)]:
            if ls:
                ls.FeatureIndex = [0] + [i + 1 for i in ls.FeatureIndex]


def marks_feature(order, cmap, where):
    """Mark positions for the new outlines, also between letters and marks of different sources."""
    rev = {}
    for c, n in cmap.items():
        rev.setdefault(n, c)
    mark_names = [n for n in order[1:] if unicodedata.category(chr(rev[n])) in ("Mn", "Me") and n in where]
    classes, member = {}, {}
    for n in mark_names:
        fit, g, move = where[n]
        a = fit.src.marks.get(g)
        if a:
            key, pos = a[0]
            c = classes.setdefault((id(fit), key), f"M{len(classes)}")
            member[n] = (c, move(*pos), rev[n])
    if not classes:
        return ""
    by_class = {}
    for n, (c, pos, ch) in member.items():
        by_class.setdefault(c, []).append((n, ch))

    def anchor(n, c, table):
        """Where a mark of class c goes on glyph n, asked from the glyph's own source."""
        fit, g, move = where[n]
        have = getattr(fit.src, table).get(g)
        if not have:
            return None
        for _, ch in by_class[c]:
            m = fit.src.cmap.get(ch)
            for key, pos in fit.src.marks.get(m, []):
                if key in have:
                    return move(*have[key])
        return None

    lines = []
    for n, (c, (x, y), ch) in member.items():
        lines.append(f"markClass \\{n} <anchor {round(x)} {round(y)}> @{c};")
    base, stack = [], []
    names = sorted(set(by_class))
    for n in order[1:]:
        if n not in where or n in mark_names:
            continue
        a = [(c, anchor(n, c, "bases")) for c in names]
        a = [(c, p) for c, p in a if p]
        if a:
            base.append(f"  pos base \\{n} " + " ".join(f"<anchor {round(p[0])} {round(p[1])}> mark @{c}" for c, p in a) + ";")
    for n in mark_names:
        if n not in member:
            continue
        a = [(c, anchor(n, c, "stacks")) for c in names]
        a = [(c, p) for c, p in a if p]
        if a:
            stack.append(f"  pos mark \\{n} " + " ".join(f"<anchor {round(p[0])} {round(p[1])}> mark @{c}" for c, p in a) + ";")
    text = LANGS + "\n".join(lines) + "\n"
    if base:
        text += "feature mark {\n lookup B {\n" + "\n".join(base) + "\n } B;\n} mark;\n"
    if stack:
        text += "feature mkmk {\n lookup S {\n" + "\n".join(stack) + "\n } S;\n} mkmk;\n"
    return text


def safe(job):
    try:
        return build(job)
    except Exception as e:  # noqa: BLE001 - one broken font must not hide the results of the others
        import traceback
        return f"FAILED {job['family']} {job['style']}: {type(e).__name__} {e}\n" + "".join(traceback.format_exc().splitlines(True)[-6:])


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    want = [a.lower() for a in sys.argv[1:]]
    jobs = [j for j in STYLES if not want or any(w in f"{j['family']} {j['style']} {j['win'][0]}".lower() for w in want)]
    with ProcessPoolExecutor(max_workers=os.cpu_count()) as ex:
        for line in ex.map(safe, jobs):
            print(line, flush=True)
