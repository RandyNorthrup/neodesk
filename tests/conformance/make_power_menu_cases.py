"""Write the power menu's conformance cases from the Python implementation (the reference while both exist).

The model (``neodesk.power_menu.model``): key sequences through fuzzel's bindings, and the menu after every key.
The fonts (``neodesk.power_menu.font``): fcft's load flags for every rendering setting, and for several font names
the metrics, single characters, kerning and shaped runs. The pixels (``neodesk.power_menu.render``): the window drawn
for menus at several scales and themes, as a SHA-256 of its rows, its sizes, and the rows under the pointer. The
native power menu must give the same for every case (crates/neodesk-shell/tests/power_menu_conformance.rs).

Fonts are the ones this machine's fontconfig finds (the package's dependencies install them), as the goldens are.
Run: .venv/bin/python tests/conformance/make_power_menu_cases.py
"""

import hashlib
import json
import random
import sys
from pathlib import Path
from typing import Any

from neodesk.power_menu import font, model, native, render
from neodesk.theme import model as themes

OUT = Path(__file__).with_name("power_menu_cases.json")
type Case = dict[str, Any]
SEED = 20261122
RANDOM_SEQUENCES = 60
RANDOM_LENGTH = 12
MODIFIER_SETS = {
    "": frozenset[model.Key](),
    "ctrl": frozenset({model.Key.CTRL}),
    "alt": frozenset({model.Key.ALT}),
    "shift": frozenset({model.Key.SHIFT}),
    "ctrl+shift": frozenset({model.Key.CTRL, model.Key.SHIFT}),
}
KEYS = sorted({key for key, _mods in model.BINDINGS} | {"x", "space"})
TYPED = ("l", "o", "s", "h", "r", "e", "t", " ", "d", "w", "n", "x", "L", "Ö", "ß", "İ")
FONTS = (
    ("sans", 13.0, 96.0),
    ("sans", 26.0, 96.0),
    ("sans", 13.0, 81.14),
    ("DejaVu Sans", 12.0, 96.0),
    ("DejaVu Sans:antialias=false", 12.0, 96.0),
    ("DejaVu Sans:embolden=true:matrix=1 0.3 0 1", 12.0, 96.0),
    ("DejaVu Sans:hintstyle=hintfull:rgba=rgb", 12.0, 96.0),
    ("DejaVu Sans:hinting=false", 15.5, 96.0),
    ("DejaVu Sans:fontfeatures=smcp", 12.0, 96.0),
    ("DejaVu Serif:autohint=true", 14.0, 96.0),
)
CHARS = (*"AVTo lgW…", "Δ", "\U0001d49c", "\U0010fffd")
PAIRS = ("AV", "To", "Wo", "lo", "VA")
RUNS = ("Power  ", "  Shut down", "  Log out", "AVATAR Wo", "ΔΣ abc", "x\U0001d49cy")
SCALES = (1.0, 2.0, 1.5, 1.25, 3.0)


def state(menu: model.Menu) -> Case:
    return {
        "text": menu.text,
        "cursor": menu.cursor,
        "selected": menu.selected,
        "matches": [[m.entry.title, [list(s) for s in m.spans]] for m in menu.matches],
        "choice": menu.choice,
    }


def run_keys(keys: list[tuple[str, str, str]]) -> Case:
    menu = model.Menu()
    steps = []
    for key, mods, text in keys:
        outcome = model.press(menu, key, MODIFIER_SETS[mods], text)
        steps.append({"outcome": outcome.value, **state(menu)})
    return {"keys": [list(k) for k in keys], "steps": steps}


def typed(text: str) -> list[tuple[str, str, str]]:
    return [(c, "", c) for c in text]


def model_cases() -> list[Case]:
    sequences: list[list[tuple[str, str, str]]] = []
    sequences.extend(  # every binding from a menu with a search and a selection
        [*typed("o "), ("Down", "", ""), ("Left", "", ""), (key, mods, "")] for key in KEYS for mods in MODIFIER_SETS
    )
    sequences.extend(
        typed(words)
        for words in ("lo", "s", "sh", "do", "o", "t d", "x", "restartrestartlock", "Lock", "log  out", "ö", "ss")
    )
    sequences += [
        [("Down", "", ""), ("Down", "", ""), ("Down", "", ""), ("x", "", "x"), ("BackSpace", "", "")],
        [("Down", "", ""), ("Down", "", ""), ("Up", "", ""), ("Down", "", ""), ("Down", "", ""), ("Down", "", "")],
        [*typed("do"), ("Home", "", ""), *typed("x"), ("End", "", ""), ("BackSpace", "", "")],
        [*typed("shut down"), ("w", "ctrl", ""), ("b", "alt", ""), ("d", "alt", ""), ("u", "ctrl", "")],
        [*typed("x"), ("Return", "", "")],
        [("Return", "shift", "")],
        [*typed("Lock"), ("Return", "shift", "")],
        [("Tab", "", ""), ("Tab", "", ""), ("ISO_Left_Tab", "", ""), ("ISO_Left_Tab", "", "")],
        [*typed("res"), ("Tab", "", "")],
        [("Page_Down", "", ""), ("Page_Up", "", ""), ("End", "ctrl", ""), ("Home", "ctrl", "")],
        [("Down", "", ""), ("Tab", "ctrl", ""), ("BackSpace", "ctrl+shift", "")],
        [("1", "alt", ""), ("percent", "alt", "%")],
        [("a", "ctrl", "a"), ("q", "ctrl", "q"), ("q", "alt", "q"), ("Q", "shift", "Q"), ("\t", "", "\t")],
        [*typed("x"), ("Down", "", ""), ("Up", "", ""), ("Page_Down", "", ""), ("Tab", "", ""), ("BackSpace", "", "")],
    ]
    rng = random.Random(SEED)  # noqa: S311 - reproducible key sequences, not secrets
    choices = [(key, mods, "") for key in KEYS for mods in ("", "ctrl")] + typed("".join(TYPED))
    for _ in range(RANDOM_SEQUENCES):
        sequences.append([rng.choice(choices) for _ in range(RANDOM_LENGTH)])
    return [run_keys(keys) for keys in sequences]


class Settings:
    """A fontconfig match's rendering settings."""

    def __init__(self, booleans: dict[str, bool], integers: dict[str, int]) -> None:
        self.booleans, self.integers = booleans, integers

    def boolean(self, key: str) -> bool | None:
        return self.booleans.get(key)

    def integer(self, key: str) -> int | None:
        return self.integers.get(key)


def flag_cases() -> list[Case]:
    cases = []
    for antialias in (None, True, False):
        for hinting in (None, True, False):
            for hintstyle in (None, 0, 1, 2, 3):
                for rgba in (None, 1, 2, 3, 4, 5):
                    for extra in (
                        {},
                        {"embeddedbitmap": False},
                        {"embeddedbitmap": False, "outline": False},
                        {"autohint": True},
                    ):
                        booleans = {k: v for k, v in (("antialias", antialias), ("hinting", hinting)) if v is not None}
                        integers = {k: v for k, v in (("hintstyle", hintstyle), ("rgba", rgba)) if v is not None}
                        booleans |= extra
                        flags, mode, antialiased = font._load_flags(Settings(booleans, integers))  # type: ignore[arg-type]
                        cases.append(
                            {
                                "booleans": booleans,
                                "integers": integers,
                                "flags": flags,
                                "render": mode,
                                "antialias": antialiased,
                            }
                        )
    return cases


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def glyph(found: font.Glyph | None) -> Case | None:
    if found is None:
        return None
    return {
        "x": found.x,
        "y": found.y,
        "width": found.width,
        "height": found.height,
        "advance": found.advance,
        "cluster": found.cluster,
        "mask": sha(found.mask.pixels()) if found.mask is not None else None,
    }


def font_cases() -> list[Case]:
    cases = []
    for family, points, dpi in FONTS:
        loaded = font.Font(family, points, dpi)
        metrics = loaded.metrics
        cases.append(
            {
                "family": family,
                "points": points,
                "dpi": dpi,
                "metrics": [
                    metrics.height,
                    metrics.ascent,
                    metrics.descent,
                    metrics.max_advance,
                    metrics.underline_position,
                    metrics.underline_thickness,
                ],
                "flags": [loaded.primary.load_flags, loaded.primary.render_mode],
                "chars": {c: glyph(loaded.char(ord(c))) for c in CHARS},
                "kerning": {p: loaded.kerning(ord(p[0]), ord(p[1])) for p in PAIRS},
                "runs": {r: [glyph(g) for g in loaded.run(r)] for r in RUNS},
            }
        )
    return cases


def menu_after(keys: list[tuple[str, str, str]]) -> model.Menu:
    menu = model.Menu()
    for key, mods, text in keys:
        model.press(menu, key, MODIFIER_SETS[mods], text)
    return menu


DRAWN: tuple[tuple[str, list[tuple[str, str, str]]], ...] = (
    ("open", []),
    ("lo", typed("lo")),
    ("down-down", [("Down", "", ""), ("Down", "", "")]),
    ("wrapped", [("Down", "", ""), ("Down", "", ""), ("Down", "", ""), ("x", "", "x"), ("BackSpace", "", "")]),
    ("no-match", typed("zz")),
    ("long", typed("restartrestartlock")),
    ("longer", typed("restart restart lock shut down AVAVAV")),
    ("cursor-home", [*typed("do"), ("Home", "", "")]),
    ("cursor-middle", [*typed("restartrestartlock"), ("Home", "", ""), *[("Right", "", "")] * 9]),
    ("unicode", typed("Δx\U0001d49c")),
    ("last", [("End", "ctrl", "")]),
)


def render_cases() -> list[Case]:
    cases = []
    for theme in ("rose-gold", "slate"):
        colors = render.themed(themes.builtin(theme))
        for scale in SCALES:
            renderer = render.Renderer(scale, render.font_size([], scale), colors)
            drawn = {}
            for name, keys in DRAWN:
                image = renderer.render(menu_after(keys))
                try:
                    drawn[name] = {"pixels": sha(image.pixels()), "stride": image.stride}
                finally:
                    image.close()
                drawn[name]["input_offset"] = renderer.input_offset
            rows = {
                f"{x},{y},{n}": renderer.row_at(x, y, n)
                for x in (0, renderer.row_x - 1, renderer.row_x, renderer.width // 2, renderer.width - renderer.row_x)
                for y in range(0, renderer.height, max(1, renderer.row_height // 3))
                for n in (6, 2)
            }
            cases.append(
                {
                    "theme": theme,
                    "scale": scale,
                    "size": [renderer.width, renderer.height],
                    "logical": list(renderer.logical_size),
                    "row_height": renderer.row_height,
                    "drawn": drawn,
                    "rows": rows,
                }
            )
    return cases


def output_cases() -> list[Case]:
    laptop = render.Output(2, 2560, 1600, 300, 190)
    monitor = render.Output(1, 1920, 1080, 600, 340)
    unknown = render.Output(1, 1280, 800, 0, 0)
    sets = {"laptop": [laptop], "both": [monitor, laptop], "unknown": [unknown], "monitor": [monitor], "none": []}
    return [
        {
            "outputs": [list(vars(o).values()) for o in outputs],
            "scale": scale,
            "size": list(render.font_size(outputs, scale)),
        }
        for outputs in sets.values()
        for scale in (1.0, 1.5, 2.0)
    ]


def colour_cases() -> list[Case]:
    cases = []
    for theme in themes.all_builtin():
        colors = render.themed(theme)
        cases.append(
            {
                "theme": theme.key,
                "colors": {
                    name: [getattr(colors, name).hex, list(_pixman(getattr(colors, name)))]
                    for name in colors.__dataclass_fields__
                },
            }
        )
    return cases


def _pixman(rgba: render.Rgba) -> tuple[int, int, int, int]:
    found: native.PixmanColor = rgba.pixman()
    return found.red, found.green, found.blue, found.alpha


SEARCH_LINES = (
    ("xa", "a b", "ba", "b a", "abc", "c ab", "cab", "a-b", "bab", "Ab Cd"),
    ("open file", "file open", "profile", "reopen", "pen", "Open File Manager", "the open road"),
    ("Grüße", "straße", "İstanbul", "ǅemal", "ΣΊΣΥΦΟΣ", "ﬁle", "x\u001cy", "tab\tbed"),
)
SEARCHES = (
    "a",
    "b",
    "ab",
    "ba",
    "a b",
    "b  a",
    "c",
    "cab",
    "x",
    "op",
    "pen",
    "o f",
    "file",
    "e",
    "fi",
    "ss",
    "\u03c3",
    "y",
)


def search_cases() -> list[Case]:
    cases: list[Case] = []
    for lines in SEARCH_LINES:
        entries = [model.Entry(i, title) for i, title in enumerate(lines)]
        cases.extend(
            {
                "lines": list(lines),
                "search": text,
                "matches": [[m.entry.title, [list(s) for s in m.spans]] for m in model.search(entries, text)],
            }
            for text in SEARCHES
        )
    return cases


def make() -> Case:
    return {
        "model": model_cases(),
        "search": search_cases(),
        "flags": flag_cases(),
        "fonts": font_cases(),
        "outputs": output_cases(),
        "colours": colour_cases(),
        "render": render_cases(),
    }


def main() -> int:
    OUT.write_text(json.dumps(make(), indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
