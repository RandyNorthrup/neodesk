"""Work out from what lines.c wrote how each Windows font gives GDI its line heights and widths.

    lines.exe "Segoe UI" Tahoma ... | python lines.py > lines.txt

A font can have a table with the line heights of some letter sizes. For a line of a given height GDI looks for the size
in it, and scales the design height if the table can't help. Which sizes are in the table shows in the letter sizes that
GDI takes for lines of 1 to 300 pixels.

family|weight|italic|sizes in the table|how the font gets its widths|...

A table without any size that GDI uses has only 255 here, which GDI never looks up. The ways to get a width are
    scaled: the design width, scaled by the height of the line
    whole: the width at the whole letter size
    mixed: whole for small letters and scaled for larger ones. Two more parts follow: the letter sizes at which all
           characters are whole, and the smallest size at which each character is scaled, as hex:size ...
"""

import sys
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from common import ONE, divided, measured, scaled

# The largest size that GDI looks up in the table, and lines from this height on are found in another way
MOST, HIGH = 254, 255
# GDI doesn't make smaller letters
SMALLEST = 2
# No table begins later than this
LAST_START = 13

type Table = Mapping[int, tuple[int, int]]
# above and below the base line, and the size of the letters
type Line = tuple[int, int, int]


@dataclass(frozen=True)
class Font:
    """The design height of a line, and what GDI makes of lines of 1, 2, 3... pixels."""

    em: int
    up: int
    down: int
    lines: list[Line]

    def line(self, height: int, table: Table | None) -> Line:
        """Return what GDI makes of a height with this table, or without one."""
        units = self.up + self.down
        scale = divided(height * ONE, units)
        size = scaled(self.em, scale)
        if size < SMALLEST:
            size, scale, height = SMALLEST, divided(SMALLEST * ONE, self.em), divided(units * SMALLEST, self.em)
        if table is not None:
            if table and size > max(table) and divided(units * size, self.em) > height:
                size -= 1
            found = find(table, size, height)
            if found in table:
                up, down = table[found]
                return up, max(0, down), found
            size = found
            if divided(units * size, self.em) > height:
                size -= 1
        return scaled(self.up, scale), scaled(self.down, scale), size

    def wrong(self, table: Table | None) -> list[tuple[int, int]]:
        """Return the letter sizes, with this table and in Windows, for the heights where the two differ."""
        lines = ((self.line(height, table), line) for height, line in enumerate(self.lines, 1))
        return [(mine[2], line[2]) for mine, line in lines if mine != line]

    def listed(self, heights: Table) -> set[int]:
        """Return the letter sizes that must be in the table: their lines aren't as high as the scaled design height."""
        scales = {size: divided(max(size, SMALLEST) * ONE, self.em) for size in heights}
        return {
            size
            for size, scale in scales.items()
            if heights[size] != (scaled(self.up, scale), scaled(self.down, scale))
        }


def find(table: Table, size: int, height: int) -> int:
    """Return the size of the letters for a line. If it isn't in the table, the design height is scaled."""
    if not table or (height >= HIGH and size > max(table)):
        return size
    first, last, listed = min(table), max(table), size in table
    high = {number: up + down for number, (up, down) in table.items()}
    at = min(max(size, first), last)
    while high.get(at, 0) > height:
        at -= 1
    if at in table:
        while high[at] < height and high.get(at + 1, height + 1) <= height:
            at += 1
        if height < HIGH:
            at = next(number for number in sorted(table) if number == at or (number < at and high[number] == height))
        return at if listed or high[at] == height else size
    if listed:
        size = max(at, 1)
    if size not in table and first < size < last and height < HIGH:
        next_one = next(number for number in sorted(table) if high[number] >= height or number == last)
        if high[next_one] == height:
            return next_one
    return size


def table_of(font: Font, heights: Table) -> Table | None:
    """Return the table that explains the most lines: begin with all sizes from one on, then take out single ones."""
    if not font.wrong(None):
        return None
    begins = [{}, *({size: line for size, line in heights.items() if size >= first} for first in range(1, LAST_START))]
    best: Table = min(begins, key=lambda table: len(font.wrong(table)))
    listed = font.listed(heights)
    while wrong := font.wrong(best):
        near = ({size + more for sizes in wrong for size in sizes for more in (0, 1)} & best.keys()) - listed
        fewer = [{size: line for size, line in best.items() if size != gone} for gone in sorted(near)]
        if not fewer:
            break
        better = min(fewer, key=lambda table: len(font.wrong(table)))
        if len(font.wrong(better)) >= len(wrong):
            break
        best = better
    return best


def ranges(sizes: list[int]) -> Iterator[str]:
    """Write sizes as 8-18 20-20."""
    begins = [size for size in sizes if size - 1 not in sizes]
    ends = [size for size in sizes if size + 1 not in sizes]
    for begin, end in zip(begins, ends, strict=True):
        yield f"{begin}-{end}"


def unscaled() -> set[tuple[str, ...]]:
    """Return the fonts in which some character at some size isn't as wide as the scaled design width."""
    ems, designs = {}, {}
    for parts in (line.split("|") for line in measured("metrics")):
        ems[tuple(parts[:3])] = int(parts[4])
        designs[tuple(parts[:3])] = dict(pair.split(":") for pair in parts[13].split())
    found = set()
    for *style, size, widths in (line.split("|") for line in measured("sizes")):
        key = tuple(style)
        scale = divided(int(size) * ONE, ems[key])
        pairs = (pair.split(":") for pair in widths.split())
        if any(scaled(int(designs[key][code]), scale) != int(width) for code, width in pairs):
            found.add(key)
    return found


def widths_of(counts: str, changed: str, odd: str, *, has_table: bool, whole: bool) -> str:
    """Tell how the font gets its widths."""
    by_line, by_size, by_plain = map(int, counts.split())
    if not whole and not (by_size if has_table else by_line):
        return "scaled"
    if has_table or not by_plain:
        return "whole"
    # letters that are scaled differ from those of the plain size at each size but the ones where all are whole
    scales = {int(part.split(":")[0]) for part in changed.split()}
    letters = {
        code: {int(size) for size in sizes.split(",") if size}
        for code, sizes in (part.split(":") for part in odd.split())
    }
    every = sorted(set().union(*letters.values()) - scales)
    starts = {code: min(HIGH, max(sizes - set(every), default=0) + 1) for code, sizes in letters.items()}
    return f"mixed|{' '.join(map(str, every))}|{' '.join(f'{code}:{size}' for code, size in starts.items())}"


def main() -> None:
    """Read the lines of lines.c."""
    metrics = {tuple(parts[:3]): parts for parts in (line.split("|") for line in measured("metrics"))}
    not_scaled = unscaled()
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")  # type: ignore[union-attr]
    for text in sys.stdin.buffer.read().decode().splitlines():
        *style, lines, counts, changed, odd = (*text.split("|"), "", "")[:7]
        about = metrics[tuple(style)]
        up, down = map(int, about[6].split())
        asked = [(int(a), int(b), int(size)) for a, b, size in (line.split(",") for line in lines.split())]
        heights = {size: (int(a), int(b)) for size, (a, b) in enumerate((x.split(",") for x in about[12].split()), 1)}
        font = Font(int(about[4]), up, down, asked)
        table = table_of(font, {size: line for size, line in heights.items() if size <= MOST})
        sizes = "" if table is None else " ".join(ranges(sorted(table))) or f"{HIGH}-{HIGH}"
        ways = widths_of(counts, changed, odd, has_table=table is not None, whole=tuple(style) in not_scaled)
        print(*style, sizes, ways, sep="|", flush=True)
        if table is not None and (wrong := font.wrong(table)):
            print(*style, f"{len(wrong)} lines not explained", file=sys.stderr)


if __name__ == "__main__":
    main()
