"""Turning a query into the launcher's sections: TOP HIT, APPLICATIONS, WEBSITES, FOLDERS, FILES, WEB SEARCH.

Apps get a bonus so an app named like the query wins close calls (as in Spotlight); websites count part of their
visit/bookmark bonus; things you open often rank higher (usage counts in the state folder).
"""

import json
import math
import os
import re
import time
import urllib.parse
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio  # noqa: E402 - must follow gi.require_version

from neodesk.desktop_entries import App  # noqa: E402
from neodesk.indexer import store  # noqa: E402
from neodesk.launcher import calculator, sources_web  # noqa: E402

LIMITS = {"app": 6, "site": 5, "dir": 5, "file": 8}
FILE_CANDIDATES = 60
APP_BONUS = 20
APP_WORD_START_SCORE = 80
APP_FALLBACK_SCORE = 25
SITE_BONUS_WEIGHT = 0.3
SITE_PATH_CHARS = 36
USAGE_FILE = "usage.json"
USAGE_MAX_ENTRIES, USAGE_KEEP = 2000, 1500
USAGE_CAP, USAGE_WEIGHT = 30.0, 8
MAX_EXTENSION_CHARS = 5
SPECIAL_FOLDER_ICONS = {
    "Downloads": "folder-download",
    "Pictures": "folder-pictures",
    "Music": "folder-music",
    "Videos": "folder-videos",
    "Documents": "folder-documents",
    "Desktop": "user-desktop",
}
INDEX_NOTICE = {
    store.IndexState.BUILDING: "File search is getting ready (the index is being built)",
    store.IndexState.MISSING: "File search is unavailable: the file index is not running",
}


@dataclass(frozen=True)
class Result:
    """One row of the launcher."""

    kind: str  # app, site, url, search, dir, file, calc, notice
    title: str
    detail: str
    kind_label: str
    key: str  # usage key
    target: str  # what opening it opens (desktop file, path, URL, value)
    icon: Gio.Icon | None = None
    favicon_of: sources_web.Site | None = None


type Sections = list[tuple[str, list[Result]]]


class Usage:
    """How often and when each result was opened (persisted as JSON in the state folder)."""

    def __init__(self, path: Path) -> None:
        """Read the record at ``path`` (missing or unreadable means none yet)."""
        self.path = path
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except OSError, ValueError:
            data = {}
        if isinstance(data, dict) and "counts" not in data:
            data = {"counts": data}  # the first format kept counts only
        counts = data.get("counts", {}) if isinstance(data, dict) else {}
        last = data.get("last", {}) if isinstance(data, dict) else {}
        self.counts: dict[str, int] = {k: v for k, v in counts.items() if isinstance(v, int)}
        self.last: dict[str, float] = {k: v for k, v in last.items() if isinstance(v, (int, float))}

    def boost(self, key: str) -> float:
        """Ranking bonus for a result opened before."""
        count = self.counts.get(key, 0)
        return min(USAGE_CAP, USAGE_WEIGHT * math.log2(1 + count)) if count else 0.0

    def record(self, key: str, now: float | None = None) -> None:
        """Count one more use and save (keeping the file small)."""
        self.counts[key] = self.counts.get(key, 0) + 1
        self.last[key] = time.time() if now is None else now
        if len(self.counts) > USAGE_MAX_ENTRIES:
            self.counts = dict(sorted(self.counts.items(), key=lambda kv: -kv[1])[:USAGE_KEEP])
            self.last = {k: v for k, v in self.last.items() if k in self.counts}
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temp = self.path.with_suffix(".tmp")
        temp.write_text(json.dumps({"counts": self.counts, "last": self.last}), encoding="utf-8")
        temp.replace(self.path)


def app_score(text: str, words: list[str], query: str) -> float:
    """App names are short: any word of the name starting with what was typed is strong ("chrome" → Google Chrome)."""
    base = store.score(text, words, query)
    name_words = [w for w in re.split(r"[\s\-_.]+", text.lower()) if w]
    if base < APP_WORD_START_SCORE and all(any(nw.startswith(w) for nw in name_words) for w in words):
        return APP_WORD_START_SCORE
    return base


def match_apps(query: str, apps: Sequence[App], usage: Usage) -> list[tuple[float, App]]:
    """Apps where every word appears in a searchable field, best first."""
    words, lowered = query.lower().split(), query.lower()
    found = []
    for app in apps:
        fields = [(text, weight) for text, weight in app.match_fields if text]
        haystack = " ".join(text for text, _ in fields).lower()
        if not words or not all(w in haystack for w in words):
            continue
        best = max(
            (app_score(t, words, lowered) * w for t, w in fields if all(word in t.lower() for word in words)),
            default=APP_FALLBACK_SCORE,
        )
        found.append((best + usage.boost(f"app:{app.id}"), app))
    found.sort(key=lambda r: (-r[0], r[1].name.lower()))
    return found


def tilde(path: str, home: Path) -> str:
    """``path`` with the home folder shown as ~."""
    home_text = str(home)
    return "~" + path[len(home_text) :] if path == home_text or path.startswith(home_text + os.sep) else path


def file_result(hit: store.Hit, home: Path) -> Result:
    """A FOLDERS or FILES row."""
    parent = str(Path(hit.path).parent)
    if hit.is_dir:
        icon_name = SPECIAL_FOLDER_ICONS.get(hit.name) if parent == str(home) else None
        icon: Gio.Icon = Gio.ThemedIcon.new_with_default_fallbacks(icon_name or "folder")
        label = "Folder"
    else:
        content_type, _uncertain = Gio.content_type_guess(hit.name, None)
        icon = Gio.content_type_get_icon(content_type)
        if Gio.content_type_is_unknown(content_type):
            extension = hit.name.rsplit(".", 1)[1] if "." in hit.name[1:] else ""
            label = f"{extension.upper()} file" if 0 < len(extension) <= MAX_EXTENSION_CHARS else "File"
        else:
            description = Gio.content_type_get_description(content_type) or "File"
            label = description[:1].upper() + description[1:]
    return Result(
        "dir" if hit.is_dir else "file", hit.name, tilde(parent, home), label, f"file:{hit.path}", hit.path, icon
    )


def app_result(app: App) -> Result:
    """An APPLICATIONS row."""
    return Result(
        "app", app.name, app.generic or app.description, "Application", f"app:{app.id}", app.filename, app.icon
    )


def site_result(site: sources_web.Site) -> Result:
    """A WEBSITES row (its favicon is looked up when the row is drawn)."""
    path = urllib.parse.urlsplit(site.url).path.rstrip("/")
    path = path if len(path) <= SITE_PATH_CHARS else path[:SITE_PATH_CHARS] + "…"
    label = "Bookmark" if site.bookmarked else "Website"
    icon = Gio.ThemedIcon.new_with_default_fallbacks("web-browser")
    return Result("site", site.title, site.host + path, label, f"site:{site.url}", site.url, icon, site)


def web_search_results(query: str, suggested: Sequence[str]) -> list[Result]:
    """The WEB SEARCH section: the typed text, then the suggestions that have arrived."""
    icon = Gio.ThemedIcon.new_with_default_fallbacks("system-search")
    detail = f"Search {sources_web.SEARCH_NAME}"
    rows = [Result("search", query, detail, "Web search", f"search:{query}", sources_web.search_url(query), icon)]
    rows += [
        Result("search", s, detail, "Suggestion", f"search:{s}", sources_web.search_url(s), icon) for s in suggested
    ]
    return rows


@dataclass(frozen=True)
class Sources:
    """Where results come from."""

    apps: Sequence[App]
    index: Path
    home: Path
    websites: sources_web.Websites | None
    usage: Usage


def _address_section(query: str) -> tuple[str, list[Result]] | None:
    address = sources_web.typed_address(query)
    if address is None:
        return None
    icon = Gio.ThemedIcon.new_with_default_fallbacks("web-browser")
    return (
        "TOP HIT",
        [Result("url", address.split("://", 1)[1], address, "Open website", f"site:{address}", address, icon)],
    )


def _file_rows(query: str, src: Sources) -> tuple[list[tuple[float, Result]], Result | None]:
    try:
        hits = store.search(src.index, query, limit=FILE_CANDIDATES)
    except store.IndexUnavailableError as err:
        notice = Result("notice", INDEX_NOTICE[err.state], "", "", "notice", "")
        return [], notice
    return [(h.score + src.usage.boost(f"file:{h.path}"), file_result(h, src.home)) for h in hits], None


def results(query: str, src: Sources, suggested: Sequence[str] = ()) -> Sections:
    """The launcher's sections for ``query`` (empty for an empty query)."""
    query = query.strip()
    if not query:
        return []
    sections: Sections = []
    address = _address_section(query)
    if address is not None:
        sections.append(address)
    value = calculator.calculate(query)
    if value is not None:
        icon = Gio.ThemedIcon.new("accessories-calculator-symbolic")
        sections.append(("CALCULATOR", [Result("calc", value, f"{query} =", "Calculator", "calc", value, icon)]))
    scored = [(s + APP_BONUS, app_result(a)) for s, a in match_apps(query, src.apps, src.usage)[: LIMITS["app"] + 1]]
    file_rows, notice = _file_rows(query, src)
    scored += file_rows
    for site in src.websites.search(query, limit=LIMITS["site"] + 1) if src.websites is not None else []:
        scored.append(
            (site.match + SITE_BONUS_WEIGHT * site.bonus + src.usage.boost(f"site:{site.url}"), site_result(site))
        )
    scored.sort(key=lambda r: -r[0])
    top = scored[0][1] if scored and value is None and address is None else None
    if top is not None:
        sections.append(("TOP HIT", [top]))
    for kind, title in (("app", "APPLICATIONS"), ("site", "WEBSITES"), ("dir", "FOLDERS"), ("file", "FILES")):
        items = [r for _, r in scored if r.kind == kind and r is not top][: LIMITS[kind]]
        if items:
            sections.append((title, items))
    if notice is not None:
        sections.append(("FILES", [notice]))
    if value is None:
        sections.append(("WEB SEARCH", web_search_results(query, suggested)))
    return sections
