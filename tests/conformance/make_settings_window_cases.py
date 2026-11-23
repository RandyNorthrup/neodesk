"""Write the Settings window's conformance cases from the Python implementation (the reference while both exist).

Each case is an input and what the reference made of it: where a dragged screen lands (``arrangement.snap``), how
the screens fit the drawing (``arrangement_view.fit``), an item list moved up or down (``page._moved``), a slider's
value as it is written beside it (``f"{v:g}{unit}"``) and the reply to a page that does not exist. The native
Settings must give the same for every case (crates/neodesk-shell/tests/settings_window_conformance.rs).
Run: .venv/bin/python tests/conformance/make_settings_window_cases.py
"""

import json
import sys
from pathlib import Path

from neodesk.settings import arrangement, arrangement_view
from neodesk.settings import controls as c
from neodesk.settings import page as page_view
from neodesk.settings.window import Settings

OUT = Path(__file__).with_name("settings_window_cases.json")
PAGE_IDS = (
    "appearance",
    "dock",
    "network",
    "bluetooth",
    "sound",
    "display",
    "power",
    "lock",
    "notifications",
    "keyboard",
    "datetime",
    "installed-apps",
    "default-apps",
    "wallpaper",
    "privacy",
    "about",
)
SCREENS = [
    [],
    [("eDP-1", 0, 0, 1280, 800)],
    [("eDP-1", 0, 0, 1280, 800), ("HDMI-A-1", 1280, 0, 1920, 1080)],
    [("eDP-1", 0, 0, 1280, 800), ("HDMI-A-1", -1920, -280, 1920, 1080), ("DP-1", 1280, 0, 2560, 1440)],
    [("eDP-1", 0, 0, 1440, 900), ("DP-1", 0, 900, 1440, 900)],
    [("A", 0, 0, 3840, 1080)],
    [("A", 0, 0, 1080, 1920), ("B", 1080, 400, 1920, 1080)],
]
DROPS = [(0, 0), (600, 100), (600, 40), (-5000, 300), (1300, 1500), (100, -2000), (1270, 790), (3000, 3000)]
VALUES = [0, 1, 0.5, 0.88, 0.884, 1.25, 2.0, 12.0, 100, 150, 1500, 6500, -100, -0.1, 1e-5, 1234567.0, 33.333333]
UNITS = ["", " %", "x", " px", " K", " min", " ms", " per second"]


def screen(spec: tuple[str, int, int, int, int]) -> c.Screen:
    return c.Screen(*spec)


def snap_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for layout in SCREENS:
        for index, moving in enumerate(layout):
            others = [screen(s) for i, s in enumerate(layout) if i != index]
            for x, y in DROPS:
                found.append(
                    {
                        "moving": list(moving),
                        "others": [list(s) for i, s in enumerate(layout) if i != index],
                        "drop": [x, y],
                        "landed": list(arrangement.snap(screen(moving), x, y, others)),
                    }
                )
    return found


def fit_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for layout in SCREENS:
        view = arrangement_view.fit([screen(s) for s in layout])
        found.append({"screens": [list(s) for s in layout], "fit": [view.scale, view.left, view.top]})
    return found


def moved_cases() -> list[dict[str, object]]:
    items = ["a", "b", "c", "d"]
    return [
        {"items": items[:n], "index": i, "step": step, "moved": page_view._moved(items[:n], i, step)}
        for n in range(1, len(items) + 1)
        for i in range(n)
        for step in (-1, 1)
    ]


def unknown_page_cases() -> list[dict[str, str]]:
    specs = [c.PageSpec(page, page, "icon", list) for page in PAGE_IDS]
    found = []
    for wrong in ("nope", "", "Appearance", "it's", 'a "quoted" one', "über"):
        holder = Settings.__new__(Settings)  # only its page list: no window
        holder.specs = specs
        try:
            holder._spec(wrong)
        except LookupError as err:
            found.append({"page": wrong, "error": str(err)})
    return found


def main() -> int:
    cases = {
        "snap": snap_cases(),
        "fit": fit_cases(),
        "moved": moved_cases(),
        "value_text": [{"value": v, "unit": u, "text": f"{v:g}{u}"} for v in VALUES for u in UNITS],
        "unknown_page": unknown_page_cases(),
    }
    OUT.write_text(json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
