"""The OpenType features of the new fonts: marks, composed letters, ligatures, and kerning."""

import unicodedata
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from typing import NamedTuple

from common import Font, GlyphOutline, Point, Table, fields
from fit import Fit
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.otlLib import builder
from fontTools.ttLib import newTable
from fontTools.ttLib.tables import otTables
from fontTools.ttLib.tables._k_e_r_n import KernTable_format_0
from source import MarkClass
from target import Target

LANGUAGES = "".join(f"languagesystem {script} dflt;\n" for script in ("DFLT", "latn", "cyrl", "grek"))
LIGATURES = {"ff": 0xFB00, "fi": 0xFB01, "fl": 0xFB02, "ffi": 0xFB03, "ffl": 0xFB04}
# Marks above a letter, and the letters that lose their dot under one: i, j, and the Ukrainian and the Serbian one
MARKS_ABOVE = range(0x300, 0x315)
DOTLESS = {0x69: 0x131, 0x6A: 0x237, 0x456: 0x131, 0x458: 0x237}
# A letter and one mark
PAIR = 2
# More pairs don't fit into a kern table
MOST_PAIRS = 10900

# The glyphs of a group and the one that stands for them
type Joined = tuple[list[str], str]


class Origin(NamedTuple):
    """Where a glyph comes from, and the function that brings a point of it to its new place."""

    fit: Fit
    name: str
    move: Callable[[Point], Point]


@dataclass
class Glyphs:
    """The glyphs of a new font."""

    order: list[str] = field(default_factory=lambda: [".notdef"])
    outlines: dict[str, GlyphOutline] = field(default_factory=dict)
    advances: dict[str, int] = field(default_factory=dict)
    cmap: dict[int, str] = field(default_factory=dict)
    origins: dict[str, Origin] = field(default_factory=dict)


def quoted(names: Iterable[str]) -> str:
    """Write glyph names for the feature language, in which a name may be a keyword."""
    return " ".join(f"\\{name}" for name in names)


def lookup(name: str, rules: Iterable[str]) -> str:
    """Write a lookup with these rules."""
    return "\n".join((f" lookup {name} {{", *rules, f" }} {name};"))


def feature(tag: str, parts: Iterable[str]) -> str:
    """Write a feature with these rules or lookups."""
    return "\n".join((f"feature {tag} {{", *parts, f"}} {tag};\n"))


def compositions(cmap: Mapping[int, str]) -> list[str]:
    """Write the rules by which a letter and its marks become the letter with the marks, the longest first."""
    found = []
    for code, name in sorted(cmap.items()):
        parts = unicodedata.normalize("NFD", chr(code))
        if len(parts) == 1 or unicodedata.normalize("NFC", parts) != chr(code):
            continue
        if all(ord(part) in cmap for part in parts):
            found.append(([cmap[ord(part)] for part in parts], name))
        # also from the letter that has all marks but the last
        last = [int(part, 16) for part in unicodedata.decomposition(chr(code)).split()]
        if len(parts) > PAIR and len(last) == PAIR and all(part in cmap for part in last):
            found.append(([cmap[part] for part in last], name))
    rules: dict[tuple[str, ...], str] = {}
    for names, name in sorted(found, key=lambda rule: -len(rule[0])):
        if name not in names:
            rules.setdefault(tuple(names), name)
    return [f"  sub {quoted(names)} by \\{name};" for names, name in rules.items()]


def compose_feature(cmap: Mapping[int, str], joined: Sequence[Joined]) -> str:
    """Compose letters with marks, take the dot from an i under a mark, and join the groups that Windows joins."""
    text, rules = "", compositions(cmap)
    if rules:
        lookups = [lookup("C", rules)]
        above = quoted(cmap[code] for code in MARKS_ABOVE if code in cmap)
        dots = [(cmap[code], cmap[bare]) for code, bare in DOTLESS.items() if code in cmap and bare in cmap]
        if above and dots:
            lookups.append(lookup("D", [f"  sub \\{name}' [{above}] by \\{bare};" for name, bare in dots]))
        text = feature("ccmp", lookups)
    if joined:
        groups = sorted(joined, key=lambda group: -len(group[0]))
        text += feature("liga", [f"  sub {quoted(names)} by \\{name};" for names, name in groups])
    return LANGUAGES + text if text else ""


def ligatures(target: Target, cmap: Mapping[int, str]) -> list[Joined]:
    """Find the groups that Windows joins and that the new font has as characters."""
    return [
        ([cmap[ord(letter)] for letter in text], cmap[code])
        for text, code in LIGATURES.items()
        if text in target.ligatures and code in cmap and all(ord(letter) in cmap for letter in text)
    ]


def add_kerning(font: Font, target: Target, cmap: Mapping[int, str], scale: float) -> None:
    """Add the pairs that GDI reports, as a kern table for GDI and as classes in GPOS for everything else."""
    pairs = {
        (cmap[left], cmap[right]): round(value * scale)
        for (left, right), value in target.kerning.items()
        if left in cmap and right in cmap and round(value * scale)
    }
    if not pairs:
        return
    numbers = {name: i for i, name in enumerate(font.getGlyphOrder())}
    first = sorted(pairs.items(), key=lambda pair: max(numbers[pair[0][0]], numbers[pair[0][1]]))[:MOST_PAIRS]
    table = fields(KernTable_format_0(apple=False), coverage=1, version=0, tupleIndex=None, kernTable=dict(first))
    font["kern"] = fields(newTable("kern"), version=0, kernTables=[table])
    if "GPOS" not in font:
        add_empty_positions(font)
    positions = font["GPOS"].table
    lookups = positions.LookupList.Lookup
    lookups.append(builder.buildLookup([kerning_classes(font, pairs)]))
    fields(positions.LookupList, LookupCount=len(lookups))
    use = fields(otTables.Feature(), FeatureParams=None, LookupListIndex=[len(lookups) - 1], LookupCount=1)
    kerning = fields(otTables.FeatureRecord(), FeatureTag="kern", Feature=use)
    positions.FeatureList.FeatureRecord.insert(0, kerning)
    for record in positions.ScriptList.ScriptRecord:
        others = (language.LangSys for language in record.Script.LangSysRecord)
        for system in (record.Script.DefaultLangSys, *others):
            if system:
                system.FeatureIndex = [0, *(i + 1 for i in system.FeatureIndex)]


def kerning_classes(font: Font, pairs: Mapping[tuple[str, str], int]) -> Table:
    """Put letters that have the same distance to all others into classes."""
    rows: dict[str, dict[str, int]] = {}
    for (left, right), value in pairs.items():
        rows.setdefault(left, {})[right] = value
    alike: dict[tuple[tuple[str, int], ...], list[str]] = {}
    for name, row in rows.items():
        alike.setdefault(tuple(sorted(row.items())), []).append(name)
    lefts = [(dict(row), tuple(sorted(names))) for row, names in alike.items()]
    columns: dict[tuple[int, ...], list[str]] = {}
    for name in sorted({right for _, right in pairs}):
        columns.setdefault(tuple(row.get(name, 0) for row, _ in lefts), []).append(name)
    matrix = {
        (names, tuple(sorted(rights))): (builder.buildValue({"XAdvance": value}), None)
        for column, rights in columns.items()
        for (_, names), value in zip(lefts, column, strict=True)
        if value
    }
    return builder.buildPairPosClassesSubtable(matrix, font.getReverseGlyphMap())


def add_empty_positions(font: Font) -> None:
    """Add a GPOS table with all scripts and nothing in it."""
    rule = LANGUAGES + "feature mark { pos \\.notdef 0; } mark;"
    addOpenTypeFeaturesFromString(font, rule, tables=["GPOS"])
    table = font["GPOS"].table
    table.LookupList.Lookup.clear()
    table.FeatureList.FeatureRecord.clear()
    for record in table.ScriptList.ScriptRecord:
        record.Script.DefaultLangSys.FeatureIndex = []


class Mark(NamedTuple):
    """A mark of the new font: its class, the place in it that goes onto the letter, and its character."""

    group: str
    place: Point
    code: int


def marks_feature(glyphs: Glyphs) -> str:
    """Write mark positions for the new outlines, also between letters and marks of different free fonts."""
    codes: dict[str, int] = {}
    for code, name in glyphs.cmap.items():
        codes.setdefault(name, code)
    drawn = [name for name in glyphs.order[1:] if name in glyphs.origins]
    marks = [name for name in drawn if unicodedata.category(chr(codes[name])) in {"Mn", "Me"}]
    groups: dict[tuple[int, MarkClass], str] = {}
    members: dict[str, Mark] = {}
    for name in marks:
        origin = glyphs.origins[name]
        anchors = origin.fit.source.marks.get(origin.name)
        if anchors:
            key, place = anchors[0]
            group = groups.setdefault((id(origin.fit), key), f"M{len(groups)}")
            members[name] = Mark(group, origin.move(place), codes[name])
    if not groups:
        return ""
    text = LANGUAGES
    for name, mark in members.items():
        text += f"markClass \\{name} <anchor {round(mark.place[0])} {round(mark.place[1])}> @{mark.group};\n"
    of_group: dict[str, list[int]] = {}
    for mark in members.values():
        of_group.setdefault(mark.group, []).append(mark.code)
    letters = [name for name in drawn if name not in marks]
    on_letters = [rule for name in letters if (rule := positions(name, glyphs.origins[name], of_group, "base"))]
    on_marks = [rule for name in members if (rule := positions(name, glyphs.origins[name], of_group, "mark"))]
    text += feature("mark", [lookup("B", on_letters)]) if on_letters else ""
    return text + (feature("mkmk", [lookup("S", on_marks)]) if on_marks else "")


def positions(name: str, origin: Origin, groups: Mapping[str, Sequence[int]], kind: str) -> str:
    """Write where the marks of each group go on a glyph, as its own free font says."""
    source = origin.fit.source
    places = (source.bases if kind == "base" else source.stacks).get(origin.name)
    if not places:
        return ""
    rule = ""
    for group in sorted(groups):
        shapes = [source.cmap[code] for code in groups[group] if code in source.cmap]
        keys = (key for shape in shapes for key, _ in source.marks.get(shape, []) if key in places)
        key = next(keys, None)
        if key:
            x, y = origin.move(places[key])
            rule += f" <anchor {round(x)} {round(y)}> mark @{group}"
    return f"  pos {kind} \\{name}{rule};" if rule else ""
