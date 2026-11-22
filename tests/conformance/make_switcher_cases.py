"""Write the window switcher's conformance cases from the Python implementation (the reference while both exist).

``neodesk.switcher.model``: how each window is named and labelled, which windows typed words leave, the screen's
logical size, the views' sizes (grid, gallery, list) for many window counts and areas, the capture width, and where
each arrow moves the selection. The native switcher must give the same for every case
(crates/neodesk-shell/tests/switcher_conformance.rs).

Run: .venv/bin/python tests/conformance/make_switcher_cases.py
"""

import json
import sys
from pathlib import Path
from typing import Any

from gi.repository import Gio

from neodesk.compositor.base import Mode, Monitor, Window
from neodesk.desktop_entries import WindowApp
from neodesk.switcher import model

OUT = Path(__file__).with_name("switcher_cases.json")
type Case = dict[str, Any]
APPS = {
    "firefox": ("Firefox", "firefox"),
    "org.gnome.nautilus": ("Files", "org.gnome.Nautilus"),
    "nautilus": ("Files", "org.gnome.Nautilus"),
    "google-chrome": ("Google Chrome", "google-chrome"),
    "brave-browser": ("Brave", None),
    "notesapp": ("Notes", None),
}
WINDOWS = (
    Window("0x1", "id1", "firefox", "firefox", "Example page — Mozilla Firefox", "1"),
    Window("0x2", "", "", "org.gnome.Nautilus", "Home", "2"),
    Window("0x3", "id3", "chrome-mail.example.com__-Default", "", "Inbox", "special:scratch"),
    Window("0x4", "id4", "chrome-mail.example.com__-Default", "", "", "3"),
    Window("0x5", "id5", "brave-app-x", "brave-app-x", "App X", "4"),
    Window("0x6", "", "NotesApp", "NotesApp", "draft.txt", "special:magic"),
    Window("0x7", "id7", "unknown-tool", "unknown-tool", "Tool", "10"),
    Window("0x8", "", "", "", "", ""),
)
SEARCHES = ("", "fire", "FIRE fox", "files home", "scratch", "magic draft", "x", "app", "  ", "tool 10", "ü")
AREAS = ((1152.0, 600.0, 0.625), (2400.0, 1200.0, 0.5625), (800.0, 1100.0, 1.6), (500.0, 300.0, 0.625))
CHROMES = ((22.0, 70.0), (0.0, 0.0), (40.0, 120.0))
COUNTS = (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 16, 17, 25, 40, 64)


def app_map() -> dict[str, WindowApp]:
    return {key: WindowApp(name, Gio.ThemedIcon.new(icon) if icon else None) for key, (name, icon) in APPS.items()}


def window(w: Window) -> list[str]:
    return [w.address, w.stable_id, w.wm_class, w.initial_class, w.title, w.workspace]


def entry_cases() -> list[Case]:
    apps = app_map()
    entries = [model.entry_of(w, apps) for w in WINDOWS]
    return [
        {
            "window": window(w),
            "app_name": e.app_name,
            "icon": e.icon.to_string() if e.icon is not None else None,
            "workspace": e.workspace,
            "special": e.special,
            "search": e.search,
        }
        for w, e in zip(WINDOWS, entries, strict=True)
    ]


def matching_cases() -> list[Case]:
    entries = [model.entry_of(w, app_map()) for w in WINDOWS]
    return [{"text": t, "shown": [entries.index(e) for e in model.matching(entries, t)]} for t in SEARCHES]


def screen_cases() -> list[Case]:
    cases: list[Case] = []
    for width, height, scale, transform in (
        (2560, 1600, 2.0, 0),
        (1920, 1080, 1.25, 1),
        (1280, 800, 0.0, 3),
        (3840, 2160, 1.5, 6),
    ):
        monitor = Monitor("M", "", Mode(width, height, 60.0), (), 0, 0, scale, transform, True, True, False, None)
        cases.append({"monitor": [width, height, scale, transform], "screen": list(model.screen_of(monitor))})
    cases.append({"monitor": None, "screen": list(model.screen_of(None))})
    return cases


def size_case(area: model.Area, chrome: tuple[float, float], count: int) -> Case:
    return {
        "area": [area.width, area.height, area.aspect],
        "chrome": list(chrome),
        "count": count,
        "grid": list(model.grid(count, area, chrome, area.width * model.MAX_SCREEN_FRACTION)),
        "gallery": list(model.gallery(count, area, chrome, (chrome[0] / 2, chrome[1] / 3), area.width * 0.72)),
        "list": model.list_thumb(count, area, (chrome[0] / 2, chrome[1] / 4), chrome),
    }


def size_cases() -> list[Case]:
    return [
        size_case(model.Area(width, height, aspect), chrome, count)
        for width, height, aspect in AREAS
        for chrome in CHROMES
        for count in COUNTS
    ]


def capture_cases() -> list[Case]:
    return [
        {"preview": p, "screen": s, "scale": k, "width": model.capture_width(p, s, k)}
        for p in (100, 640, 1500)
        for s in (1280.0, 1536.0, 2560.0)
        for k in (1.0, 1.25, 2.0)
    ]


def move_cases() -> list[Case]:
    cases = []
    for count in (1, 2, 3, 5, 7, 8, 9, 13):
        for columns in (None, 1, 2, 3, 4, 8):
            for index in (None, -1, 0, 1, count // 2, count - 1, count):
                for step in ((1, 0), (-1, 0), (0, 1), (0, -1)):
                    found = model.move(index, count, step, columns)
                    cases.append({"index": index, "count": count, "step": list(step), "columns": columns, "to": found})
    return cases


def make() -> Case:
    return {
        "entries": entry_cases(),
        "matching": matching_cases(),
        "screens": screen_cases(),
        "sizes": size_cases(),
        "captures": capture_cases(),
        "moves": move_cases(),
        "initial": [
            {"count": n, "selected": None if (s := model.initial_selection(entries[:n])) is None else entries.index(s)}
            for entries in [[model.entry_of(w, {}) for w in WINDOWS]]
            for n in range(4)
        ],
    }


def main() -> int:
    OUT.write_text(json.dumps(make(), indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
