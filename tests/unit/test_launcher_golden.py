"""AC-LAUNCH-1/2/3: what the launcher shows, section by section and in order, for a fixed set of sources.

Scores and weights decide the order; this golden file makes any change to them visible in review. Regenerate
after an intended change with NEODESK_UPDATE_GOLDEN=1 and review the diff before committing.
"""

import json
import os
import sqlite3
from pathlib import Path

from neodesk.desktop_entries import App
from neodesk.indexer import store, walker
from neodesk.launcher import ranking, sources_web

GOLDEN = Path(__file__).parents[1] / "golden" / "launcher" / "results.txt"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
QUERIES = ("note", "chrome", "pro", "git", "calc", "2+3*4", "example.com", "photos.txt", "zz", "text ed", "budget 2026")
LONG_AGO = 10_000_000_000_000_000  # Chrome time (µs since 1601): 1917, so no recency bonus whatever today is


def app(name: str, generic: str = "", keywords: tuple[str, ...] = (), categories: tuple[str, ...] = ()) -> App:
    ident = name.lower().replace(" ", "-") + ".desktop"
    return App(ident, name, generic, "", keywords, name.lower().split()[0], categories, f"/usr/share/{ident}", None)


def sources(tmp: Path) -> ranking.Sources:
    home = tmp / "home"
    db = store.Store(tmp / "index.db")
    names = [
        ("notes.md", False, 1),
        ("Projects", True, 0),
        ("project-plan.odt", False, 2),
        ("budget 2026.ods", False, 1),
        ("chrome-notes.txt", False, 3),
        ("git", True, 1),
        ("photos.txt", False, 4),
        ("Gitlab notes", True, 2),
    ]
    db.replace_all(walker.Entry(str(home / n), n, d, 0, depth) for n, d, depth in names)
    db.set_state(store.IndexState.READY)
    db.close()
    profile = tmp / "chrome" / "Default"
    profile.mkdir(parents=True)
    conn = sqlite3.connect(profile / "History")
    conn.execute(
        "CREATE TABLE urls (url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)"
    )
    rows = [
        ("https://github.com/notes/app", "Notes app on GitHub", 40, 2),
        ("https://www.example.com/", "Example", 9, 5),
        ("https://notes.example.org/today", "Today's notes", 3, 0),
        ("https://git-scm.com/docs", "Git docs", 12, 1),
        ("https://www.google.com/search?q=notes", "notes - Google Search", 50, 0),
    ]
    conn.executemany("INSERT INTO urls VALUES (?, ?, ?, ?, ?, 0)", [(*r, LONG_AGO) for r in rows])
    conn.commit()
    conn.close()
    (profile / "Bookmarks").write_text(
        json.dumps(
            {
                "roots": {
                    "bookmark_bar": {
                        "children": [
                            {"type": "url", "name": "Project board", "url": "https://board.example.com/project"}
                        ]
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    apps = [
        app("Google Chrome", "Web Browser", ("internet",)),
        app("Calculator", categories=("Utility",)),
        app("Text Editor", keywords=("notes",)),
        app("Notes", "Note taking"),
        app("Git GUI", "Version control"),
    ]
    usage = ranking.Usage(tmp / "usage.json")
    usage.record("app:text-editor.desktop", now=0)
    return ranking.Sources(apps, tmp / "index.db", home, sources_web.Websites([profile]), usage)


def render(query: str, src: ranking.Sources) -> list[str]:
    lines = [f"> {query}"]
    for title, results in ranking.results(query, src):
        lines.append(f"  {title}")
        # A file's type label comes from the system's MIME database and language, so it is left out.
        lines += [
            f"    {r.kind} | {r.title} | {r.detail} | {'' if r.kind == 'file' else r.kind_label} | {r.target}"
            for r in results
        ]
    return lines


def test_launcher_results_match_golden(tmp_path: Path) -> None:
    src = sources(tmp_path)
    text = "\n".join(line.replace(str(tmp_path), "<tmp>") for q in QUERIES for line in render(q, src)) + "\n"
    if UPDATE:
        GOLDEN.write_text(text, encoding="utf-8")
    assert GOLDEN.read_text(encoding="utf-8") == text
