"""The owner's volumes, made synthetically in a test home, for measuring the surfaces at the size they are used.

Measured on the owner's machine (2026-11-22): two Chrome profiles whose history the launcher reads (Default with
1 714 pages, "Profile 1" with 19 069), the apps installed on this machine (37 with the fixtures), and a file index of
about 7 500 files in 860 folders. Nothing is copied from the owner's home: the pages, names and files are made up,
at those counts. ``populate`` writes them into a test home before the surfaces are opened; ``DATA_DIRS`` lets the
process see this machine's installed apps and their real icons. ``desktop_settings`` gives a test home the owner's
icon theme: GTK indexes the whole theme and parses its SVG icons, and with Papirus-Dark the desktop process held
91 MB anonymous after start where GTK's default theme gave 73 (the harness missed the live figure until it had it).
"""

import json
import sqlite3
from pathlib import Path

from neodesk.indexer import store, walker

PROFILES = {"Default": 1_714, "Profile 1": 19_069}
INDEX_FILES = 7_500
INDEX_FOLDERS = 860
DATA_DIRS = "/usr/local/share:/usr/share"  # this machine's apps and icons, after the test's own data folder
ICON_THEME = "Papirus-Dark"  # the owner's (gtk-4.0/settings.ini)
WORDS = [
    "news",
    "mail",
    "docs",
    "maps",
    "photos",
    "music",
    "video",
    "shop",
    "bank",
    "travel",
    "weather",
    "sport",
    "code",
    "wiki",
    "forum",
    "blog",
    "cloud",
    "drive",
    "calendar",
    "notes",
    "recipes",
    "games",
    "learn",
    "search",
    "store",
    "cars",
    "homes",
    "jobs",
    "health",
    "books",
    "movies",
]
CHROME_EPOCH_OFFSET_S = 11_644_473_600  # Chrome counts microseconds from 1601


def _history(profile: Path, pages: int) -> None:
    profile.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(profile / "History")
    conn.execute(
        "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INT, typed_count INT, "
        "last_visit_time INT, hidden INT)"
    )
    now_us = (1_790_000_000 + CHROME_EPOCH_OFFSET_S) * 1_000_000
    rows = []
    for i in range(pages):
        word = WORDS[i % len(WORDS)]
        host = f"{word}{i % 997}.example.com"
        rows.append(
            (
                f"https://{host}/{word}/{i}?ref=start",
                f"{word.title()} page {i} - {host}",
                1 + (i * 7) % 60,
                (i * 3) % 4,
                now_us - (i * 3_600_000_000),
                0,
            )
        )
    conn.executemany(
        "INSERT INTO urls (url, title, visit_count, typed_count, last_visit_time, hidden) VALUES (?, ?, ?, ?, ?, ?)",
        rows,
    )
    conn.commit()
    conn.close()
    marks = [{"type": "url", "name": f"{w.title()} bookmark", "url": f"https://{w}.example.org/"} for w in WORDS]
    bookmarks = {"roots": {"bookmark_bar": {"children": marks, "type": "folder", "name": "Bookmarks bar"}}}
    (profile / "Bookmarks").write_text(json.dumps(bookmarks), encoding="utf-8")


def _index(home: Path) -> None:
    db = store.Store(home / ".cache" / "neodesk" / store.DB_NAME)
    folders = [home / f"{WORDS[i % len(WORDS)]}-{i}" for i in range(INDEX_FOLDERS)]
    entries = [walker.Entry(str(f), f.name, True, 0, 1) for f in folders]
    for i in range(INDEX_FILES):
        folder = folders[i % INDEX_FOLDERS]
        name = f"{WORDS[(i * 7) % len(WORDS)]}-notes-{i}.{('txt', 'pdf', 'png', 'md', 'rs')[i % 5]}"
        entries.append(walker.Entry(str(folder / name), name, False, 0, 2))
    db.replace_all(entries)
    db.set_state(store.IndexState.READY)
    db.close()


def populate(home: Path) -> None:
    """Write the browser profiles and the file index into ``home``."""
    chrome = home / ".config" / "google-chrome"
    for name, pages in PROFILES.items():
        _history(chrome / name, pages)
    profiles = {name: {"name": name} for name in PROFILES}
    local_state = {"profile": {"info_cache": profiles, "last_used": "Profile 1"}}
    (chrome / "Local State").write_text(json.dumps(local_state), encoding="utf-8")
    _index(home)


def desktop_settings(home: Path) -> None:
    """Give ``home`` the owner's GTK settings: their icon theme, found in ``DATA_DIRS``."""
    if not any((Path(d) / "icons" / ICON_THEME / "index.theme").is_file() for d in DATA_DIRS.split(":")):
        msg = f"the owner's icon theme {ICON_THEME} is not installed: the figures would not be the owner's"
        raise FileNotFoundError(msg)
    gtk = home / ".config" / "gtk-4.0"
    gtk.mkdir(parents=True, exist_ok=True)
    (gtk / "settings.ini").write_text(f"[Settings]\ngtk-icon-theme-name={ICON_THEME}\n", encoding="utf-8")
