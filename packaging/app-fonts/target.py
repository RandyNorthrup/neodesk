"""What GDI reports about the fonts of Windows (measured/, by the programs in measure/)."""

import math
from collections.abc import Iterable
from dataclasses import dataclass
from functools import cache

from common import Font, GlyphOutline, fields, glyph, measured

# Name, weight, and 1 for italic, as a program asks GDI for it
type Style = tuple[str, int, int]

# The last field of a line in the list letters has letters in it, among them the character that separates the fields
LETTER_FIELDS = 17
JOINED = ("fi", "fl", "ff", "ffi", "ffl", "tt", "ti", "ft", "Th")
# An italic frame that is this much wider than the upright one leans
LEANS = 1.02
# The flags in the OS/2 table for italic and bold, and how many parts of a degree an angle can have
ITALIC, BOLD, FIXED_POINT = 1, 0x20, 1 << 16
SCRIPT_FIELDS = ("XSize", "YSize", "XOffset", "YOffset")


@dataclass(frozen=True)
class Measurements:
    """All lists, by style."""

    metrics: dict[Style, list[str]]
    letters: dict[Style, list[str]]
    numbers: dict[Style, list[str]]
    lines: dict[Style, list[str]]
    bold: dict[Style, list[str]]
    pairs: dict[Style, dict[tuple[int, int], int]]
    joined: dict[Style, set[str]]
    strokes: dict[Style, dict[str, list[float]]]
    sizes: dict[Style, dict[int, dict[int, int]]]
    missing: dict[Style, list[int]]


def style(parts: list[str]) -> Style:
    """Read the style at the beginning of a line."""
    return parts[0], int(parts[1]), int(parts[2])


def numbers(text: str) -> list[int]:
    """Read numbers with spaces between them."""
    return [int(number) for number in text.split()]


def sizes_in(span: str) -> range:
    """Read a range of sizes such as 8-254."""
    first, last = map(int, span.split("-"))
    return range(first, last + 1)


def by_character(text: str) -> dict[int, int]:
    """Read pairs of a character (hexadecimal) and a number."""
    return {int(code, 16): int(value) for code, value in (pair.split(":") for pair in text.split())}


@cache
def measurements() -> Measurements:
    """Read all lists."""
    lines = {
        name: [line.split("|", LETTER_FIELDS - 1) for line in measured(name)]
        for name in (
            "metrics",
            "letters",
            "numbers",
            "lines",
            "bold",
            "kerning",
            "joined",
            "strokes",
            "sizes",
            "missing",
        )
    }
    sizes: dict[Style, dict[int, dict[int, int]]] = {}
    for parts in lines["sizes"]:
        sizes.setdefault(style(parts), {})[int(parts[3])] = by_character(parts[4])
    pairs = {}
    for parts in lines["kerning"]:
        triples = (triple.split(",") for triple in parts[5].split())
        pairs[style(parts)] = {(int(left, 16), int(right, 16)): int(value) for left, right, value in triples}
    joined = {}
    for parts in lines["joined"]:
        groups = (group.split(",") for group in parts[3].split())
        joined[style(parts)] = {
            letters
            for letters, (glyphs, _, first, *_) in zip(JOINED, groups, strict=False)
            if int(glyphs) == 1 and first.startswith("0")
        }
    strokes = {
        style(parts): {stroke[0]: [int(value) / 1000 for value in stroke[2:].split(",")] for stroke in parts[3].split()}
        for parts in lines["strokes"]
    }
    return Measurements(
        metrics={style(parts): parts for parts in lines["metrics"]},
        letters={style(parts): parts for parts in lines["letters"] if len(parts) == LETTER_FIELDS},
        numbers={style(parts): parts for parts in lines["numbers"]},
        lines={style(parts): parts for parts in lines["lines"]},
        bold={style(parts): parts for parts in lines["bold"]},
        pairs=pairs,
        joined=joined,
        strokes=strokes,
        sizes=sizes,
        missing={style(parts): numbers(parts[3]) for parts in lines["missing"]},
    )


class Target:
    """What GDI reports about one style of a Windows font."""

    def __init__(self, family: str, weight: int, italic: int) -> None:
        """Take the style's part of all lists."""
        lists, asked = measurements(), (family, weight, italic)
        metrics, letters = lists.metrics[asked], lists.letters[asked]
        self.name, self.weight, self.italic, self.em = family, weight, italic, int(metrics[4])
        self.kerning = lists.pairs.get(asked, {})
        self.ligatures = lists.joined.get(asked, set())
        self.sizes = lists.sizes.get(asked, {})
        # upright and level strokes, as part of the em
        self.upright, self.level = lists.strokes[asked]["l"][0], lists.strokes[asked]["H"][1]
        self.typo, self.win, self.mac, self.under, self.strike = (numbers(part) for part in metrics[5:10])
        self.heights = [(int(up), int(down)) for up, down in (line.split(",") for line in metrics[12].split())]
        self.widths = by_character(metrics[13])
        self.angle = int(letters[4]) / 10
        self.average, self.largest = int(letters[5]), int(letters[6])
        self.panose = numbers(letters[13])
        self.character_sets = [int(part, 16) for part in letters[15].split()]
        more = lists.numbers[asked]
        self.flags, self.slope, self.smallest, self.gap = int(more[4], 16), numbers(more[5]), int(more[6]), int(more[7])
        # width, height, and place of small letters below and above the line
        self.subscript, self.superscript = numbers(f"{more[8]} {more[9]}"), numbers(f"{more[10]} {more[11]}")
        # of capital and small letters
        self.capitals, self.small = numbers(more[12])
        self.same_width, self.caret = int(more[13]), int(more[14])
        spans, kind, *mixed = lists.lines[asked][3:]
        listed = [size for span in spans.split() for size in sizes_in(span)]
        # the sizes in the table with the line heights; the height of others is scaled
        self.lines = {size: self.heights[size - 1] for size in listed}
        # whether the widths follow the height of a line exactly, or are those of the whole letter size
        self.scaled = kind == "scaled"
        # if small letters are whole and larger ones scaled: the sizes at which all are whole, and where scaling starts
        self.whole = set(numbers(mixed[0])) if mixed else set()
        self.starts = by_character(mixed[1]) if mixed else {}
        # from which size on the width of a letter that GDI makes bold comes from the normal one: the usual size, 0 for
        # a font with a bold style, and that of single characters
        usual, starts = lists.bold[asked][3:] if asked in lists.bold else ("0", "")
        self.bold, self.bold_starts = int(usual), by_character(starts)
        # what it shows for a character that it doesn't have: advance, left and upper edge, width, height
        self.absent = lists.missing[asked]
        # left and upper edge, width, and height of some letters
        self.box = {
            letter[0]: [int(edge) for edge in letter[2:].split(",")]
            for letter in letters[16].split(" ")
            if len(letter) > len("x=")
        }

    def at(self, size: int, codes: Iterable[int]) -> dict[int, int]:
        """Return the widths of characters in pixels at a size."""
        odd = self.sizes.get(size, {})
        return {code: odd.get(code, (2 * self.widths[code] * size + self.em) // (2 * self.em)) for code in codes}

    def top(self, letter: str) -> int:
        """Return the upper edge of a letter."""
        return self.box[letter][1]

    def bottom(self, letter: str) -> int:
        """Return the lower edge of a letter."""
        return self.box[letter][1] - self.box[letter][3]

    def absent_glyph(self, scale: float) -> tuple[GlyphOutline, int]:
        """Draw an empty frame for characters that the font lacks, where Windows shows something; with its advance."""
        advance, x, y, wide, high = (value * scale for value in self.absent)
        if not (wide and high):
            return glyph([], [], []), round(advance)
        upright = measurements().missing.get((self.name, self.weight, 0), self.absent)[3] * scale
        lean = wide - upright if self.italic and wide > LEANS * upright else 0
        edge = 0.09 * min(wide - lean, high)
        right = wide - lean
        corners = [(0, 0), (0, high), (right, high), (right, 0)]
        corners += [(edge, edge), (right - edge, edge), (right - edge, high - edge), (edge, high - edge)]
        points = [(x + a + lean * b / high, y - high + b) for a, b in corners]
        return glyph(points, [1] * len(points), [3, 7]), round(advance)


def write_numbers(font: Font, target: Target, scale: float) -> None:
    """Write what the font says about itself: flags, slope, smallest size, line gap, and the place of small letters."""
    bold, italic = bool(target.flags & BOLD), bool(target.flags & ITALIC)
    small = {
        f"y{name}{field}": round(value * scale)
        for name, values in (("Subscript", target.subscript), ("Superscript", target.superscript))
        for field, value in zip(SCRIPT_FIELDS, values, strict=True)
    }
    heights = {"sCapHeight": round(target.capitals * scale), "sxHeight": round(target.small * scale)}
    fields(font["OS/2"], fsSelection=target.flags, **heights, **small)
    fields(font["head"], macStyle=bold | italic << 1, lowestRecPPEM=target.smallest)
    fields(font["hhea"], lineGap=round(target.gap * scale))
    fields(font["hhea"], caretSlopeRise=target.slope[0], caretSlopeRun=target.slope[1])
    fields(font["hhea"], caretOffset=round(target.caret * scale))
    # Windows rounds the angle down to a tenth of a degree, so it can't be any lower
    angle = math.ceil(target.angle * FIXED_POINT) / FIXED_POINT
    fields(font["post"], italicAngle=angle, isFixedPitch=target.same_width)
