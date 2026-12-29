"""What GDI reports about the fonts of Windows (measured/, by the programs in measure/)."""

from dataclasses import dataclass
from functools import cache

from common import GlyphOutline, glyph, measured

# Name, weight, and 1 for italic, as a program asks GDI for it
type Style = tuple[str, int, int]

# The last field of a line in the list letters has letters in it, among them the character that separates the fields
LETTER_FIELDS = 17
JOINED = ("fi", "fl", "ff", "ffi", "ffl", "tt", "ti", "ft", "Th")
# An italic frame that is this much wider than the upright one leans
LEANS = 1.02


@dataclass(frozen=True)
class Measurements:
    """All lists, by style."""

    metrics: dict[Style, list[str]]
    letters: dict[Style, list[str]]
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


def by_character(text: str) -> dict[int, int]:
    """Read pairs of a character (hexadecimal) and a number."""
    return {int(code, 16): int(value) for code, value in (pair.split(":") for pair in text.split())}


@cache
def measurements() -> Measurements:
    """Read all lists."""
    lines = {
        name: [line.split("|", LETTER_FIELDS - 1) for line in measured(name)]
        for name in ("metrics", "letters", "kerning", "joined", "strokes", "sizes", "missing")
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
        # what it shows for a character that it doesn't have: advance, left and upper edge, width, height
        self.absent = lists.missing[asked]
        # left and upper edge, width, and height of some letters
        self.box = {
            letter[0]: [int(edge) for edge in letter[2:].split(",")]
            for letter in letters[16].split(" ")
            if len(letter) > len("x=")
        }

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
