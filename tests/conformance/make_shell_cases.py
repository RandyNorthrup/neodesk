"""Write the desktop process's conformance cases from the Python implementation (the reference while both exist).

Each case is an input and what the reference made of it: the dock's arc, magnification, wake look and burst; the
flip card's turn; the orb's spots; the launcher's calculator, typed addresses, URLs, suggestions, website search and
ranking; All applications' filtering and sorting; package details; the wallpaper each monitor shows; usage records;
latency figures. The native desktop process must give the same for every case
(crates/neodesk-shell/tests/conformance.rs). Floats are written as Python's repr (they read back exactly);
non-finite ones as "nan", "inf" and "-inf".
Run: .venv/bin/python tests/conformance/make_shell_cases.py
"""

import json
import math
import sqlite3
import sys
import tempfile
from collections import deque
from collections.abc import Callable, Sequence
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from neodesk import config
from neodesk.all_apps import model as all_apps_model
from neodesk.desktop_entries import App
from neodesk.dock import layout, pins, wake
from neodesk.dock import window as dock_window
from neodesk.indexer import store, walker
from neodesk.launcher import calculator, ranking, sources_web
from neodesk.settings.backends import packages, wallpaper
from neodesk.theme import model
from neodesk.ui import flip, latency, orb

OUT = Path(__file__).with_name("shell_cases.json")
NOW = 1_763_700_000.0  # a fixed "now" (2025-11-21) for recency and the slideshow
TILE_SIZES = (40, 48, 64, 72)  # [dock] tile_size: the ends of its range and two sizes between


def num(value: float) -> object:
    """A float as JSON can carry it exactly."""
    if math.isnan(value):
        return "nan"
    if math.isinf(value):
        return "inf" if value > 0 else "-inf"
    return value


def arc_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for pinned in range(layout.MAX_PINS + 1):
        for spacing in (0.6, 0.8, 1.0, 1.3, 1.6):
            slots, apex = layout.arc(pinned, spacing)
            found.append(
                {
                    "pinned": pinned,
                    "spacing": spacing,
                    "apex": apex,
                    "slots": [[s.x, s.y, s.size, s.index] for s in slots],
                }
            )
    for pinned, spacing in ((17, 1.0), (2, 0.0), (2, -1.5)):
        try:
            layout.arc(pinned, spacing)
        except ValueError as err:
            found.append({"pinned": pinned, "spacing": spacing, "error": str(err)})
    # The [dock] tile_size setting: cases without "tile" are at the default size.
    for tile in TILE_SIZES:
        for pinned in range(layout.MAX_PINS + 1):
            for spacing in (0.6, 1.0, 1.6):
                slots, apex = layout.arc(pinned, spacing, tile)
                found.append(
                    {
                        "pinned": pinned,
                        "spacing": spacing,
                        "tile": tile,
                        "apex": apex,
                        "slots": [[s.x, s.y, s.size, s.index] for s in slots],
                    }
                )
    for refused in (31.5, 20.0, math.nan):
        try:
            layout.arc(4, 1.0, refused)
        except ValueError as err:
            found.append({"pinned": 4, "spacing": 1.0, "tile": num(refused), "error": str(err)})
    return found


def magnify_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    pointers: list[tuple[float, float] | None] = [None, (0.0, -112.0), (-150.0, -90.0), (40.0, -200.0), (300.0, 50.0)]
    # Cases without "tile" are at the default size.
    arcs: list[tuple[int, float, int | None]] = [(0, 1.0, None), (4, 1.0, None), (7, 1.6, None), (16, 0.6, None)]
    arcs += [(4, 1.0, TILE_SIZES[0]), (7, 1.6, TILE_SIZES[-1]), (16, 1.0, TILE_SIZES[-1])]
    for pinned, spacing, tile in arcs:
        slots, _apex = layout.arc(pinned, spacing) if tile is None else layout.arc(pinned, spacing, tile)
        sized = {} if tile is None else {"tile": tile}
        pointers_here = [*pointers, (slots[0].x, slots[0].y), (slots[-1].x + 10, slots[-1].y - 30)]
        found.extend(
            {
                "pinned": pinned,
                "spacing": spacing,
                **sized,
                "pointer": list(pointer) if pointer else None,
                "magnification": magnification,
                "scales": layout.magnified(slots, pointer, magnification),
            }
            for pointer in pointers_here
            for magnification in (1.0, 1.5, 2.0)
        )
        found.extend(
            {
                "pinned": pinned,
                "spacing": spacing,
                **sized,
                "extent_magnification": magnification,
                "extent": list(layout.extent(slots, magnification)),
            }
            for magnification in (0.5, 1.0, 1.5, 2.0)
        )
    return found


def wake_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for distance in (None, 0.0, 20.0, 35.9, 36.0, 50.0, 70.0, 89.9, 90.0, 150.0):
        for wake_distance, radius in ((90.0, 36.0), (40.0, 36.0), (200.0, 24.0), (36.5, 36.0)):
            look = wake.look(distance, wake_distance, radius)
            found.append(
                {
                    "distance": distance,
                    "wake_distance": wake_distance,
                    "radius": radius,
                    "look": [look.scale, look.opacity],
                }
            )
    return found


def burst_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for pinned in (0, 3, 8):
        slots, apex = layout.arc(pinned, 1.0)
        for speed in (0.25, 1.0, 4.0):
            frames = []
            for slot in slots:
                for elapsed in (0.0, 10.0, 45.0, 100.0, 199.5, 380.0, 500.0, 2000.0):
                    f = dock_window.burst_frame(slot, apex, elapsed, speed=speed)
                    frames.append([slot.index, elapsed, f.dx, f.dy, f.scale, f.opacity])
            found.append(
                {
                    "pinned": pinned,
                    "speed": speed,
                    "total": dock_window.burst_total_ms(slots, apex, speed),
                    "frames": frames,
                }
            )
    # The burst at the largest tile size (cases without "tile" are at the default size).
    tile = TILE_SIZES[-1]
    slots, apex = layout.arc(3, 1.0, tile)
    frames = [
        [slot.index, elapsed, f.dx, f.dy, f.scale, f.opacity]
        for slot in slots
        for elapsed in (0.0, 100.0, 380.0, 2000.0)
        for f in [dock_window.burst_frame(slot, apex, elapsed, speed=1.0)]
    ]
    found.append(
        {
            "pinned": 3,
            "tile": tile,
            "speed": 1.0,
            "total": dock_window.burst_total_ms(slots, apex, 1.0),
            "frames": frames,
        }
    )
    return found


def flip_cases() -> list[list[object]]:
    found: list[list[object]] = []
    for elapsed in (0.0, 1.0, 55.0, 110.0, 219.9, 220.0, 300.0, 439.0, 440.0, 1000.0):
        angle = flip.angle_at(elapsed)
        found.append([elapsed, angle, flip.width_at(angle) if angle is not None else None])
    return found


def orb_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for key in config.THEME_NAMES:
        theme = model.builtin(key)
        for t in (0.0, 0.85, 3.3, 17.99, 1234.5678, 1_209_600.123456):
            for width, height, awake in ((72, 72, True), (72, 72, False), (48, 60, True), (128, 128, False)):
                spots = orb.spots(t, theme, width, height, awake=awake)
                found.append(
                    {
                        "theme": key,
                        "t": t,
                        "size": [width, height],
                        "awake": awake,
                        "spots": [[s.x, s.y, s.rx, s.ry, s.angle, s.colour.hex, s.alpha] for s in spots],
                    }
                )
    return found


CALCULATIONS = [
    "2*(3+4)",
    "2^10",
    "2^100",
    "2**1000",
    "9^999 // 9^998",
    "sqrt(2)",
    "sqrt(16)",
    "15%",
    "50%",
    "12.5%",
    "7 // 2",
    "-7 // 2",
    "-7 % 3",
    "7 % -3",
    "7.5 % -2",
    "-7.5 % 2",
    "7.5 // -2",
    "-0.0 // 1",
    "1/3",
    "2/3",
    "10/4",
    "1/7",
    "2**-1",
    "2**-1074",
    "2**-1075",
    "2.0**-1074",
    "-2**2",
    "(-2)**2",
    "2**3**2",
    "(-8)**(1/3)",
    "abs((-8)**0.5)",
    "abs((-1)**0.5)",
    "abs((-8)**0.5 * 2)",
    "abs((-8)**0.5 + 1)",
    "abs(1/(-4)**0.5)",
    "abs(((-4)**0.5)**2)",
    "0b101+0o17",
    "0b1_01*2",
    "0o7_7+1",
    "1_000*2",
    "1__0+1",
    "1_+1",
    "0_0+1",
    "00+1",
    "01+1",
    "00.5+1",
    "1e3+1",
    "1e-3*2",
    "1.e2+1",
    ".5+.5",
    "5.+1",
    "1e400-1",
    "1e308*10",
    "-1e308*10",
    "1e308*10-1e308*10",
    "round(2.5)",
    "round(3.5)",
    "round(-2.5)",
    "round(2.675)",
    "round(1e300)",
    "round(1e300)+1",
    "floor(2.7)",
    "floor(-2.7)",
    "ceil(2.1)",
    "ceil(-2.1)",
    "floor(1e20)",
    "abs(-5)",
    "abs(-5.5)",
    "log(1000)",
    "log(10**400)",
    "ln(e)",
    "ln(10**400)",
    "log(0)",
    "log(-1)",
    "ln(0.5)",
    "sin(pi)",
    "cos(0)",
    "tan(pi/4)",
    "sin(1e22)",
    "sqrt(-1)",
    "sqrt(10**400)",
    "cos(1e400)",
    "(sqrt)(16)",
    "sqrt(1)(2)",
    "sqrt()",
    "pi(2)",
    "pi*2",
    "e**2",
    "2pi",
    "2 pi",
    "12345678901.5*1",
    "123456789012345.5*1",
    "1234567890123456*1.0",
    "0.1+0.2",
    "1/3*3",
    "100/3",
    "1e15/1",
    "1e16/1",
    "999999999999999.0*1",
    "3\u00d74",  # the multiplication sign people paste
    "8\u00f72",
    "1,000+1",
    "1 000+1",
    "2 3",
    "(1",
    "1)",
    "1+",
    "+1",
    "--1",
    "-+-1",
    "1++1",
    "1+-1",
    "2***3",
    "2**-0",
    "0**0",
    "0**-1",
    "0.0**-1",
    "0**0.5",
    "(-1)**1e300",
    "(-1)**0.5*0",
    "(-2)**1.5",
    "2**1001",
    "2**1000.5",
    "2.0**10000",
    "10**-400",
    "(9^999)^999",
    "((9^999)^999)^999",
    "(10**200)**3 % 7",
    "10**4300 // 10**4299",
    "10**4299",
    "10**4300+0",
    "-10**4300",
    "9**9**9",
    "1/0",
    "1//0",
    "1%0",
    "1.0/0",
    "1.0//0.0",
    "1.5%0.0",
    "0/5",
    "0/-5",
    "-0.0+0",
    "1-1.0",
    "hello",
    "import os",
    "1+x",
    "",
    "42",
    "  7*6  ",
    "1if 1else 2",
    "1 if 1 else 2",
    "not 1",
    "1 and 2",
    "(1 for i in s)",
    "abs(-2)(3)",
    "_",
    "_1+1",
    "1e5.5",
    "1.5.5+1",
    "...+1",
    "0x10+1",
    "1j+1",
    "round(nan)",
    "floor(1e400)",
    "100000000000000000000.5*1",
    "2**53+1.0",
    "(2**53+1)/1",
    "(2**70+1)/3",
    "10**30/3",
    "1/(10**320)",
    "-(10**30)/7",
    "(10**400)/(10**399)",
    "10**400/1",
    "3.5//1",
    "-3.5//1",
    "5%-0.0",
    "1e-320*1e-10",
    "sqrt(2)*sqrt(2)",
    "floor(-0.5)",
    "round(-0.5)",
    "ceil(-0.5)",
    "0.1*3",
    "1.0e2",
    "1e2",
    "2e-5*1",
    "0.00001234*1",
    "1234567.891*1",
    "cos(pi)",
    "abs(-0.0)",
    "round(0.5)+round(1.5)",
    "log(10)",
    "ln(1)",
]


def calculator_cases() -> list[list[object]]:
    found: list[list[object]] = [[text, calculator.calculate(text)] for text in CALCULATIONS]
    operands = ["7", "-3", "2.5", "0.5", "-0.25", "10**20", "1e300", "(-2)", "0"]
    for a in operands:
        for op in ("+", "-", "*", "/", "//", "%", "**"):
            for b in operands:
                text = f"{a}{op}{b}"
                found.append([text, calculator.calculate(text)])
    for function in calculator.FUNCTIONS:
        for argument in ("0", "1", "-1", "2.5", "-2.5", "1e300", "10**400", "(-4)**0.5", "pi"):
            text = f"{function}({argument})"
            found.append([text, calculator.calculate(text)])
    return found


ADDRESSES = [
    "example.com",
    "Example.COM",
    "https://a.b/c d",
    "notes.md",
    "notes.MD",
    "report.pdf",
    "a.b/notes.md",
    "localhost",
    "localhost:8080/x",
    "127.0.0.1:3000",
    "192.168.1.1",
    "10.0.0.2/path",
    "999.1.1.1",
    "my-site.co.uk",
    "http://x",
    "https://x.org/?q=1",
    "ftp://x.org",
    "plain words",
    "word",
    "a.b",
    "a.bc",
    " example.com ",
    "sub.example.com:443/a/b",
    "xn--bcher-kva.de",
    "bücher.de",
    "ex_ample.com",
    "-example.com",
    "example.c",
]
URLS = [
    "https://www.Example.com/a/?q=1#top",
    "HTTPS://WWW.Example.COM:80/a",
    "http://user@[::1]:8/x",
    "http://exa\tmple.com/p",
    "http://[bad/x",
    "https://a.com",
    "https://a.com/",
    "http://a.com//",
    "https://bücher.de/x?y",
    "https://www.google.com/search?q=x",
    "https://www.google.co.uk/",
    "https://duckduckgo.com/html?q=a",
    "https://www.google.com/maps",
    "https://search.brave.com/search?q=a",
    "https://bing.com",
    "http://a.com:x/",
    "http://[::1]x/",
    "http://v1.abc/",
    "http://[v1.abc]/",
    "http://[vz.abc]/",
    "http://[1.2.3.4]/",
    "https://u:p@Host.Example:8080/p;a?b#c",
    "https://xn--bcher-kva.de/",
    "https://ex\uff0fample.com/",  # a full-width solidus in the host
    "http://a.com?x#y",
    "https://www.youtube.com/watch?v=abc&t=1",
    "http://www.",
    "https://www.www.x.org/",
]
SUGGESTION_BODIES = [
    '["brow",["brow","browser","  ","brown",3,"brows","more"]]',
    "{}",
    '["brow"]',
    '["brow","x"]',
    "not json",
    '["brow",["BROW"," Browser ","b"]]',
    '[1,["a","b","c","d","e"]]',
]


def web_cases() -> dict[str, object]:
    return {
        "addresses": [[text, sources_web.typed_address(text)] for text in ADDRESSES],
        "search_urls": [[text, sources_web.search_url(text)] for text in ["a b/c", " café au ", "1+1=2", "&?#%", "ü"]],
        "urls": [
            [url, *_split_or_error(url), sources_web.is_search_page(url) if _splits(url) else None] for url in URLS
        ],
        "suggestions": [
            [query, body, sources_web.suggestions(query, enabled=True, fetch=_answer(body))]
            for query in ("brow", " Brow ", "b")
            for body in SUGGESTION_BODIES
        ],
        "suggestion_urls": [[q, _suggest_url(q)] for q in ("café au", "a", "  ab ", "a/b?c")],
    }


def _answer(body: str) -> Callable[[str, float], bytes]:
    """A fetch that answers every request with ``body``."""

    def fetch(_url: str, _timeout: float) -> bytes:
        return body.encode()

    return fetch


def _splits(url: str) -> bool:
    try:
        sources_web._split.__wrapped__(url)
    except ValueError:
        return False
    return True


def _split_or_error(url: str) -> list[object]:
    try:
        return [list(sources_web._split.__wrapped__(url)), sources_web.host_of(url), sources_web.page_key(url)]
    except ValueError:
        return [None, None, None]


def _suggest_url(query: str) -> str | None:
    seen: list[str] = []

    def fetch(url: str, _timeout: float) -> bytes:
        seen.append(url)
        return b"[]"

    sources_web.suggestions(query, enabled=True, fetch=fetch)
    return seen[0] if seen else None


HISTORY = [
    ("https://zebra-crossing.example/", "Zebra crossing guide", 90, 5, 13_400_000_000_000_000),
    ("https://www.zebra-crossing.example/", "Zebras (www)", 3, 0, 0),
    ("https://example.com/zebra/notes", "", 4, 0, 13_406_000_000_000_000),
    ("https://www.google.com/search?q=zebra", "zebra - Google Search", 40, 0, 13_406_100_000_000_000),
    ("https://shop.example/zebra-print", "Zebra print shop", 12, 1, 13_405_000_000_000_000),
    ("https://shop.example/zebra-stripes", "Zebra stripes", 11, 0, 13_390_000_000_000_000),
    ("https://shop.example/zebra-socks", "Zebra socks", 10, 0, 13_406_150_000_000_000),
    ("http://İstanbul.example/zebra", "İstanbul zebra", 2, 0, 13_406_150_000_000_000),
    ("https://crossing.example/a\nb", "multi\nline zebra", 1, 0, 0),
    ("HTTPS://UPPER.EXAMPLE/Zebra", "Upper ZEBRA", 7, 2, 13_406_140_000_000_000),
    ("https://docs.rs/zebra", "zebra - Rust", 25, 3, 13_406_160_000_000_000),
]
BOOKMARKS = {
    "roots": {
        "bookmark_bar": {
            "children": [
                {"type": "url", "url": "https://zebra-crossing.example/", "name": "Zebra (bookmarked)"},
                {"type": "url", "url": "https://zoo.example/zebra", "name": ""},
                {"type": "url", "url": "ftp://zoo.example/zebra", "name": "ftp zebra"},
                {"type": "folder", "children": [{"type": "url", "url": "https://deep.example/zebra", "name": 5}]},
            ]
        },
        "other": {"children": {"not": "a list"}},
    }
}
SITE_QUERIES = [
    "zebra",
    "Zebra crossing",
    "zebra shop",
    "z",
    "zebra rust",
    "crossing zebra",
    "istanbul",
    "upper",
    "ze br",
]


def websites_cases() -> dict[str, object]:
    with tempfile.TemporaryDirectory() as scratch:
        profile = Path(scratch) / "google-chrome" / "Default"
        profile.mkdir(parents=True)
        conn = sqlite3.connect(profile / "History")
        conn.execute(
            "CREATE TABLE urls "
            "(url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)"
        )
        conn.executemany("INSERT INTO urls VALUES (?, ?, ?, ?, ?, 0)", HISTORY)
        conn.commit()
        conn.close()
        (profile / "Bookmarks").write_text(json.dumps(BOOKMARKS), encoding="utf-8")
        sites = sources_web.Websites([profile])
        searches = [
            [
                query,
                limit,
                [[s.url, s.title, s.match, s.bonus, s.bookmarked, s.host] for s in sites.search(query, limit, NOW)],
            ]
            for query in SITE_QUERIES
            for limit in (3, 6)
        ]
    return {"history": [list(row) for row in HISTORY], "bookmarks": BOOKMARKS, "now": NOW, "searches": searches}


def app(name: str, **fields: object) -> App:
    values: dict[str, object] = {
        "id": f"{name.lower().replace(' ', '-')}.desktop",
        "name": name,
        "generic": "",
        "description": "",
        "keywords": (),
        "executable": "",
        "categories": (),
        "filename": f"/usr/share/applications/{name.lower().replace(' ', '-')}.desktop",
        "icon": None,
    }
    values |= fields
    return App(**values)  # type: ignore[arg-type]


APPS = [
    app(
        "Google Chrome", generic="Web Browser", executable="google-chrome-stable", categories=("Network", "WebBrowser")
    ),
    app("Calculator", keywords=("math", "sum"), categories=("Utility", "Calculator"), description="Do sums"),
    app("kitty", generic="Terminal emulator", executable="kitty", categories=("System", "TerminalEmulator")),
    app("Visual Studio Code", generic="Text Editor", executable="code", categories=("Development", "IDE")),
    app("GIMP", generic="Image Editor", executable="gimp-2.10", categories=("Graphics", "2DGraphics")),
    app("Files", id="org.gnome.Nautilus.desktop", executable="nautilus", categories=("System", "FileManager")),
    app("Zebra Tool", keywords=("stripes",), categories=("Game",)),
    app("über App", generic="Ünicode", categories=()),
    app("calc-two", executable="", categories=("Office",)),
]


def app_fields(a: App) -> dict[str, object]:
    return {
        "id": a.id,
        "name": a.name,
        "generic": a.generic,
        "description": a.description,
        "keywords": list(a.keywords),
        "executable": a.executable,
        "categories": list(a.categories),
        "filename": a.filename,
    }


USAGE = {
    "counts": {"app:calculator.desktop": 5, "app:kitty.desktop": 2, "file:/home/u/zebra.txt": 9},
    "last": {"app:kitty.desktop": 1700000000.5, "app:gimp.desktop": 1600000000},
}
RANK_QUERIES = [
    "chrome",
    "web",
    "calc",
    "term",
    "code",
    "zebra",
    "2*21",
    "example.com",
    "u",
    "über",
    "gimp image",
    "nautilus",
    "c",
]
ENTRIES = [
    ("/home/u/zebra.txt", "zebra.txt", False),
    ("/home/u/Downloads", "Downloads", True),
    ("/home/u/Documents/calc sheet.ods", "calc sheet.ods", False),
    ("/home/u/code", "code", True),
    ("/home/u/notes.zzqq", "notes.zzqq", False),
    ("/home/u/archive.toolongext", "archive.toolongext", False),
    ("/srv/web/index.html", "index.html", False),
    ("/home/u/.webrc", ".webrc", False),
]


def ranking_cases() -> dict[str, object]:
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        (root / "usage.json").write_text(json.dumps(USAGE), encoding="utf-8")
        usage = ranking.Usage(root / "usage.json")
        db = store.Store(root / "file-index.db")
        db.replace_all(
            [walker.Entry(path, name, is_dir, 1_700_000_000.0, path.count("/") - 2) for path, name, is_dir in ENTRIES]
        )
        db.set_state(store.IndexState.READY)
        db.close()
        source = ranking.Sources(APPS, root / "file-index.db", Path("/home/u"), None, usage)
        missing = ranking.Sources(APPS, root / "missing.db", Path("/home/u"), None, usage)

        def rows(sections: ranking.Sections) -> list[object]:
            return [
                [
                    title,
                    [
                        [
                            r.kind,
                            r.title,
                            r.detail,
                            r.kind_label,
                            r.key,
                            r.target,
                            r.icon.to_string() if r.icon else None,
                        ]
                        for r in items
                    ],
                ]
                for title, items in sections
            ]

        results = [[q, rows(ranking.results(q, source, ["sug one", "sug two"]))] for q in RANK_QUERIES]
        no_index = [[q, rows(ranking.results(q, missing))] for q in ("zebra", "2+2")]
    matches = [[q, [[score, a.id] for score, a in ranking.match_apps(q, APPS, usage)]] for q in RANK_QUERIES]
    scores = [
        [text, query, ranking.app_score(text, query.lower().split(), query.lower())]
        for text in ("Google Chrome", "google-chrome-stable", "Visual Studio Code", "über App", "a.b_c-d e")
        for query in ("chrome", "goo chr", "code", "vis stu", "über", "b c", "x")
    ]
    return {
        "apps": [app_fields(a) for a in APPS],
        "usage": USAGE,
        "entries": [list(e) for e in ENTRIES],
        "results": results,
        "no_index": no_index,
        "matches": matches,
        "app_scores": scores,
        "tilde": [[p, ranking.tilde(p, Path("/home/u"))] for p in ("/home/u", "/home/u/x", "/home/user2/x", "/etc")],
    }


def all_apps_cases() -> dict[str, object]:
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        (root / "usage.json").write_text(json.dumps(USAGE), encoding="utf-8")
        usage = ranking.Usage(root / "usage.json")
    sizes = {
        APPS[1].filename: packages.PackageInfo(packages.Source.REPOSITORY, "calc", 300, system=False),
        APPS[2].filename: packages.PackageInfo(packages.Source.FOREIGN, "kitty", 9000, system=False),
        APPS[4].filename: packages.PackageInfo(packages.Source.REPOSITORY, "gimp", None, system=False),
    }
    favorites = {"kitty.desktop", "gimp.desktop"}
    cases = []
    for query in ("", "c", "web", "term emu", "Ü", "zzz"):
        for category in all_apps_model.CATEGORIES:
            for favorites_only in (False, True):
                shown = all_apps_model.visible(
                    APPS, query, category, favorites_only=favorites_only, favorites=lambda i: i in favorites
                )
                ordered = {
                    s.value: [a.id for a in all_apps_model.ordered(shown, s, usage, sizes)] for s in all_apps_model.Sort
                }
                cases.append(
                    {"query": query, "category": category, "favorites_only": favorites_only, "ordered": ordered}
                )
    return {
        "categories": list(all_apps_model.CATEGORIES),
        "sorts": [s.value for s in all_apps_model.Sort],
        "favorites": sorted(favorites),
        "sizes": {path: info.size_bytes for path, info in sizes.items()},
        "cases": cases,
    }


PACMAN_QO = """/usr/share/applications/calc.desktop is owned by calc 1.0-1
error: No package owns /home/u/.local/share/applications/mine.desktop
/usr/share/applications/sddm.desktop is owned by sddm 0.21-1
/usr/share/applications/yay.desktop is owned by yay-bin 12.0-1
   /usr/share/applications/spaced.desktop is owned by spaced 1-1
"""
PACMAN_QI = """Name            : calc
Installed Size  : 318.42 MiB
Description     : a: b

Name            : sddm
Installed Size  : 2.50 KiB

Name            : yay-bin
Installed Size  : 9 B
Name            : spaced
Installed Size  : 1.5 GiB
"""


def packages_cases() -> dict[str, object]:
    files = [
        "/usr/share/applications/calc.desktop",
        "/home/u/.local/share/applications/mine.desktop",
        "/usr/share/applications/sddm.desktop",
        "/usr/share/applications/yay.desktop",
        "/usr/share/applications/spaced.desktop",
        "/var/lib/flatpak/exports/share/applications/org.App.desktop",
    ]
    answers = {"-Qo": PACMAN_QO, "-Qi": PACMAN_QI, "-Qqm": "yay-bin\nother\n"}
    asked: list[list[str]] = []

    def run(argv: Sequence[str]) -> str:
        asked.append(list(argv))
        return answers[argv[1]]

    found = packages.catalogue(files, run)
    return {
        "sizes": [
            [text, packages.parse_size(text)]
            for text in ("318.42 MiB", "12 B", "1.5 PiB", "big", "", "1 2 KiB", "0.1 KiB", "3 GiB")
        ],
        "info": packages.parse_info(PACMAN_QI),
        "files": files,
        "answers": answers,
        "asked": asked,
        "catalogue": {
            path: [info.source.value, info.package, info.size_bytes, info.system, info.removable]
            for path, info in found.items()
        },
    }


def wallpaper_cases() -> dict[str, object]:
    with tempfile.TemporaryDirectory() as scratch:
        home = Path(scratch)
        for name in ("a.png", "shows/b.JPG", "shows/c.webp", "shows/notes.txt", "shows/.hidden.png", "d.jpeg"):
            (home / name).parent.mkdir(parents=True, exist_ok=True)
            (home / name).write_bytes(b"x")
        files = ["a.png", "shows/b.JPG", "shows/c.webp", "shows/notes.txt", "shows/.hidden.png", "d.jpeg"]
        settings = [
            config.WallpaperConfig(),
            config.WallpaperConfig(mode="image", image="~/a.png"),
            config.WallpaperConfig(mode="image", image="~/gone.png"),
            config.WallpaperConfig(mode="image", image="relative.png"),
            config.WallpaperConfig(mode="image", image="~/a.png", slideshow_folder="~/shows", slideshow_minutes=1),
            config.WallpaperConfig(mode="image", slideshow_folder="~/missing"),
            config.WallpaperConfig(
                mode="image", image="~/a.png", per_monitor=("eDP-1 = ~/d.jpeg", "HDMI-A-1=~/gone.png", " =~/a.png", "x")
            ),
            config.WallpaperConfig(mode="colour", image="~/a.png", colour="#123456", fit="fit"),
        ]
        cases = []
        for chosen in settings:
            for output in ("eDP-1", "HDMI-A-1", ""):
                for moment in (NOW, NOW + 60, NOW + 125):
                    found = wallpaper.background(chosen, output, home, moment)
                    cases.append(
                        {
                            "settings": {
                                "mode": chosen.mode,
                                "image": chosen.image,
                                "colour": chosen.colour,
                                "fit": chosen.fit,
                                "per_monitor": list(chosen.per_monitor),
                                "slideshow_folder": chosen.slideshow_folder,
                                "slideshow_minutes": chosen.slideshow_minutes,
                            },
                            "output": output,
                            "now": moment,
                            "image": str(found.image.relative_to(home)) if found.image else None,
                            "colour": found.colour,
                            "fit": found.fit,
                        }
                    )
    return {"files": files, "cases": cases}


def usage_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for text in (
        '{"app:a": 3, "app:b": 1.5, "app:c": true}',
        '{"counts": {"x": 2}, "last": {"x": 5, "y": "z"}}',
        "[1]",
        "nope",
        '{"counts": {"a": 0}}',
    ):
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / "usage.json"
            path.write_text(text, encoding="utf-8")
            usage = ranking.Usage(path)
            boosts = {key: usage.boost(key) for key in ("app:a", "app:b", "app:c", "x", "a", "zzz")}
            usage.record("app:é", 12.5)
            usage.record("x", 13.0)
            found.append({"text": text, "boosts": boosts, "written": path.read_text(encoding="utf-8")})
    return found


def latency_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for samples in ([30.04, 10.0, 20.06, 40.0], [5.0], [float(i) for i in range(503)], [0.05, 0.15, 0.25, 0.35]):
        record = latency.Latency()
        for value in samples:
            record.record("dock", value)
        found.append({"samples": samples, "stats": record.stats()})
    record = latency.Latency(samples={"x": deque([1.0], maxlen=latency.SAMPLES_KEPT)})
    found.append({"samples": [1.0], "stats": record.stats()})
    return found


def pins_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    terminal_lists = [None, "# a comment\n\n  kitty.desktop \nfoot.desktop\n", "missing.desktop\n", "#kitty.desktop\n"]
    pinned_lists = [
        ["kitty.desktop", "@terminal", "gone.desktop", "calculator.desktop"],
        ["@terminal"],
        ["calculator.desktop"] * 3,
        [a.id for a in APPS] * 2,
    ]
    for terminals in terminal_lists:
        with tempfile.TemporaryDirectory() as scratch:
            home = Path(scratch)
            if terminals is not None:
                (home / "xdg-terminals.list").write_text(terminals, encoding="utf-8")
            with mock.patch("neodesk.paths.resolve", return_value=SimpleNamespace(config_home=home)):
                found.extend(
                    {
                        "terminals": terminals,
                        "pinned": pinned,
                        "resolved": [a.id for a in pins.resolve(pinned, APPS)],
                        "unpin_kitty": list(pins.unpin(pinned, "kitty.desktop", APPS)),
                        "pin_gimp": list(pins.pin(pinned, "gimp.desktop", APPS)),
                    }
                    for pinned in pinned_lists
                )
    return found


def main() -> int:
    cases = {
        "arc": arc_cases(),
        "magnify": magnify_cases(),
        "wake": wake_cases(),
        "burst": burst_cases(),
        "flip": flip_cases(),
        "orb": orb_cases(),
        "calculator": calculator_cases(),
        "web": web_cases(),
        "websites": websites_cases(),
        "ranking": ranking_cases(),
        "all_apps": all_apps_cases(),
        "packages": packages_cases(),
        "wallpaper": wallpaper_cases(),
        "usage": usage_cases(),
        "latency": latency_cases(),
        "pins": pins_cases(),
    }
    text = json.dumps(cases, ensure_ascii=False, indent=1, default=num)
    OUT.write_text(text + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
