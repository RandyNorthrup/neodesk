"""Websites for the launcher: history and bookmarks of Chromium-family browsers, typed addresses, web searches.

History and favicons are read from the browsers' own SQLite files with ``immutable=1``: the browser keeps them
open and locked while it runs, and immutable read-only access neither waits for nor disturbs it. Bookmarks are
the JSON files the browser writes (``Bookmarks`` and ``AccountBookmarks``).

``suggestions`` is the only code in NeoDesk that sends anything off the machine: what you type, to Google's
public suggestion endpoint, and only when web suggestions are enabled. Replies are size-limited, time out, and are
parsed defensively; any failure means no suggestions, never an error.
"""

import bisect
import functools
import json
import math
import re
import sqlite3
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable, Iterator, Sequence
from dataclasses import dataclass, field
from pathlib import Path

from neodesk.indexer.store import score as name_score

BROWSERS = {  # config name -> (display name, profile root under $XDG_CONFIG_HOME)
    "google-chrome": ("Google Chrome", "google-chrome"),
    "chromium": ("Chromium", "chromium"),
    "brave": ("Brave", "BraveSoftware/Brave-Browser"),
    "vivaldi": ("Vivaldi", "vivaldi"),
    "microsoft-edge": ("Microsoft Edge", "microsoft-edge"),
}
SEARCH_URL = "https://www.google.com/search?q={}"
SEARCH_NAME = "Google"
SUGGEST_ENDPOINT = "https://suggestqueries.google.com/complete/search?"
SUGGEST_URL = SUGGEST_ENDPOINT + "client=firefox&q={}"
SUGGEST_LIMIT = 4
SUGGEST_TIMEOUT_S = 2.0
SUGGEST_MAX_BYTES = 64 * 1024
SUGGEST_MIN_CHARS = 2
USER_AGENT = "Mozilla/5.0"
CANDIDATES = 300
PER_HOST = 2
BOOKMARK_BONUS = 20
PATH_ONLY_MATCH = 25
HOST_MATCH_BONUS = 5
CHROME_EPOCH_S = 11644473600  # 1601-01-01 to 1970-01-01
MICROSECONDS = 1_000_000
SECONDS_PER_DAY = 86400
NEVER_VISITED_DAYS = 365
RECENCY = ((3, 12), (14, 8), (60, 4))  # (younger than days, bonus)
FRECENCY_CAP = 25.0
VISIT_WEIGHT, TYPED_WEIGHT, TYPED_CAP = 5, 4, 5
FAVICON_PX = 64
URL_CACHE_SIZE = 8192  # parsed hosts/page keys; history URLs repeat from one keystroke to the next
URL_RE = re.compile(
    r"^(https?://\S+|localhost(:\d+)?(/\S*)?|\d{1,3}(\.\d{1,3}){3}(:\d+)?(/\S*)?|"
    r"[a-z0-9-]+(\.[a-z0-9-]+)*\.[a-z]{2,}(:\d+)?(/\S*)?)$",
    re.IGNORECASE,
)
FILE_SUFFIXES = frozenset(
    {
        "txt",
        "md",
        "py",
        "sh",
        "js",
        "json",
        "lua",
        "conf",
        "png",
        "jpg",
        "pdf",
        "svg",
        "c",
        "h",
        "go",
        "rs",
        "toml",
        "yaml",
        "yml",
        "css",
        "html",
        "log",
        "csv",
        "desktop",
        "service",
        "so",
    }
)
LOCAL_PREFIXES = ("localhost", "127.", "192.168.", "10.")
SEARCH_PAGES = re.compile(r"^(www\.)?(google\.[a-z.]+|bing\.com|duckduckgo\.com|search\.brave\.com)$")

type Fetch = Callable[[str, float], bytes]


def typed_address(query: str) -> str | None:
    """The URL to open when ``query`` is a web address, else None (``notes.md`` is a file name, not a site)."""
    text = query.strip()
    if " " in text or not URL_RE.match(text):
        return None
    if "://" not in text and "/" not in text and text.rsplit(".", 1)[-1].lower() in FILE_SUFFIXES:
        return None
    if "://" not in text:
        text = ("http://" if text.startswith(LOCAL_PREFIXES) else "https://") + text
    return text


def search_url(query: str) -> str:
    """The web-search URL for ``query``."""
    return SEARCH_URL.format(urllib.parse.quote_plus(query.strip()))


_FAST_SCHEMES = ("http://", "https://")
_NETLOC_END = re.compile(r"[/?#]")
_UNSAFE = frozenset("\t\r\n[]")  # urlsplit removes or validates these; such URLs take its slower path


@functools.lru_cache(maxsize=URL_CACHE_SIZE)
def _split(url: str) -> tuple[str, str, str]:
    """(host, path, query) exactly as ``urllib.parse.urlsplit`` gives them, faster for plain http(s) URLs.

    History has tens of thousands of URLs and each new query reaches hundreds not parsed before; urlsplit was
    most of a keystroke's time. Anything unusual (another scheme, control characters, IPv6 brackets, non-ASCII
    hosts) goes to urlsplit itself.
    """
    if url.startswith(_FAST_SCHEMES) and url[0] > " " and not _UNSAFE.intersection(url):
        rest = url.partition("://")[2]
        end = _NETLOC_END.search(rest)
        netloc, tail = (rest[: end.start()], rest[end.start() :]) if end else (rest, "")
        if netloc.isascii():
            tail = tail.partition("#")[0]
            path, _, query = tail.partition("?")
            host = netloc.rpartition("@")[2].partition(":")[0].lower()
            return host, path, query
    parts = urllib.parse.urlsplit(url)
    return parts.hostname or "", parts.path, parts.query


def host_of(url: str) -> str:
    """The host without ``www.``."""
    return _split(url)[0].removeprefix("www.")


def page_key(url: str) -> str:
    """The same page whatever the scheme, ``www.``, fragment or trailing slash."""
    host, path, query = _split(url)
    return f"{host.removeprefix('www.')}{path.rstrip('/')}?{query}"


def is_search_page(url: str) -> bool:
    """Whether ``url`` is a results page of a search engine (old searches are not "websites")."""
    host, path, _ = _split(url)
    return bool(SEARCH_PAGES.match(host)) and path.rstrip("/") in {"/search", "", "/html"}


def http_get(url: str, timeout: float) -> bytes:
    """GET ``url`` with a generic user agent, reading at most SUGGEST_MAX_BYTES (+1 to detect overflow).

    Only the suggestion endpoint may be fetched; any other URL (another host, a file: URL) is refused.
    """
    if not url.startswith(SUGGEST_ENDPOINT):
        msg = f"refusing to fetch {url!r}: only {SUGGEST_ENDPOINT} is allowed"
        raise ValueError(msg)
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})  # noqa: S310  # nosec B310 - checked above
    with urllib.request.urlopen(request, timeout=timeout) as response:  # noqa: S310  # nosec B310 - checked above
        return bytes(response.read(SUGGEST_MAX_BYTES + 1))


def suggestions(query: str, *, enabled: bool, fetch: Fetch = http_get) -> list[str]:
    """Google's suggestions for ``query`` (call off the main thread); [] when disabled or on any failure."""
    text = query.strip()
    if not enabled or len(text) < SUGGEST_MIN_CHARS:
        return []
    try:
        body = fetch(SUGGEST_URL.format(urllib.parse.quote(text)), SUGGEST_TIMEOUT_S)
        if len(body) > SUGGEST_MAX_BYTES:
            return []
        data = json.loads(body.decode("utf-8", errors="replace"))
    except OSError, urllib.error.URLError, ValueError, TimeoutError:
        return []
    if not isinstance(data, list) or len(data) < 2 or not isinstance(data[1], list):  # noqa: PLR2004 - [query, list]
        return []
    found = [s for s in data[1] if isinstance(s, str) and s.strip() and s.strip().lower() != text.lower()]
    return found[:SUGGEST_LIMIT]


@dataclass(frozen=True)
class Site:
    """A page from history or bookmarks."""

    url: str
    title: str
    match: float
    bonus: float
    profile: Path
    bookmarked: bool = False
    host: str = field(init=False)

    def __post_init__(self) -> None:
        """Derive the host."""
        object.__setattr__(self, "host", host_of(self.url))

    @property
    def score(self) -> float:
        """Match plus visits/recency/bookmark bonus."""
        return self.match + self.bonus


def profiles(config_home: Path, browsers: Sequence[str] = tuple(BROWSERS)) -> list[Path]:
    """Every profile folder of the chosen installed Chromium-family browsers, each browser's last used first."""
    found = []
    for name in browsers:
        folder = BROWSERS[name][1]
        root = config_home / folder
        try:
            state = json.loads((root / "Local State").read_text(encoding="utf-8")).get("profile", {})
            names = list(state.get("info_cache", {}))
            last = state.get("last_used")
            names.sort(key=lambda n: n != last)
        except OSError, ValueError, AttributeError:
            names = ["Default"]
        found += [root / n for n in names if (root / n).is_dir()]
    return found


def _readonly(path: Path) -> sqlite3.Connection:
    return sqlite3.connect(f"file:{urllib.parse.quote(str(path))}?immutable=1", uri=True, timeout=0.5)


def _bookmarks(profile: Path) -> list[tuple[str, str]]:
    found: list[tuple[str, str]] = []

    def walk(node: object) -> None:
        if not isinstance(node, dict):
            return
        url = node.get("url", "")
        if node.get("type") == "url" and isinstance(url, str) and url.startswith(("http://", "https://")):
            found.append((url, str(node.get("name") or url)))
        for child in node.get("children", []) or []:
            walk(child)

    for name in ("Bookmarks", "AccountBookmarks"):
        try:
            roots = json.loads((profile / name).read_text(encoding="utf-8")).get("roots", {})
        except OSError, ValueError, AttributeError:
            continue
        for root in roots.values() if isinstance(roots, dict) else []:
            walk(root)
    return found


def _match(words: list[str], query: str, title: str, url: str) -> float:
    """How well a page matches: title, then host, then anywhere in the URL; 0 if a word is missing."""
    return _match_lowered(words, query, title, title.lower(), url, url.lower())


def _match_lowered(words: list[str], query: str, title: str, title_l: str, url: str, url_l: str) -> float:  # noqa: PLR0913, PLR0917 - the hot path takes what it has already lower-cased
    if not all(w in title_l or w in url_l for w in words):
        return 0
    host = host_of(url).lower()
    by_title = name_score(title, words, query) if all(w in title_l for w in words) else 0
    by_host = name_score(host, words, query) + HOST_MATCH_BONUS if all(w in host for w in words) else 0
    return max(by_title, by_host) or PATH_ONLY_MATCH


def _weight(visits: int, typed: int) -> float:
    return min(FRECENCY_CAP, VISIT_WEIGHT * math.log2(1 + visits) + TYPED_WEIGHT * min(typed, TYPED_CAP))


def _recency(last_visit: int, now: float) -> float:
    if last_visit:
        age_days = max(0.0, (now - (last_visit / MICROSECONDS - CHROME_EPOCH_S)) / SECONDS_PER_DAY)
    else:
        age_days = NEVER_VISITED_DAYS
    return next((bonus for days, bonus in RECENCY if age_days < days), 0)


@dataclass(frozen=True)
class _Visit:
    url: str
    title: str
    visits: int
    typed: int
    last_visit: int
    haystack: str  # lower-case "title url", what words are matched against
    weight: float  # the part of frecency that does not depend on the time of the search

    @property
    def title_l(self) -> str:
        """The lower-case title (the start of the haystack)."""
        return self.haystack[: len(self.title)]

    @property
    def url_l(self) -> str:
        """The lower-case URL (the end of the haystack)."""
        return self.haystack[len(self.title) + 1 :]


HISTORY_SQL = (
    "SELECT url, title, visit_count, typed_count, last_visit_time FROM urls "
    "WHERE hidden = 0 AND url LIKE 'http%' ORDER BY visit_count DESC"
)


def _load_history(path: Path) -> list[_Visit]:
    try:
        conn = _readonly(path)
        try:
            rows = conn.execute(HISTORY_SQL).fetchall()
        finally:
            conn.close()
    except sqlite3.Error:
        return []
    return [
        _Visit(
            url,
            (title or "").replace(RECORD_END, " "),
            visits,
            typed,
            last,
            f"{title or ''} {url}".lower().replace(RECORD_END, " "),
            _weight(visits, typed),
        )
        for url, title, visits, typed, last in rows
    ]


RECORD_END = "\n"  # separates haystacks in a profile's joined text; removed from the haystacks themselves


@dataclass(frozen=True)
class _History:
    """A profile's visits, most visited first, with every haystack joined into one text for fast scanning."""

    visits: list[_Visit]
    text: str
    starts: list[int]  # where each visit's haystack begins in ``text``

    @classmethod
    def of(cls, visits: list[_Visit]) -> _History:
        starts, offset = [], 0
        for visit in visits:
            starts.append(offset)
            offset += len(visit.haystack) + len(RECORD_END)
        return cls(visits, RECORD_END.join(v.haystack for v in visits), starts)

    def containing(self, words: list[str]) -> Iterator[_Visit]:
        """Visits whose haystack has every word, in order.

        The longest word is found with ``str.find`` over the joined text, so rows without it cost nothing in Python.
        """
        first, *rest = sorted(words, key=len, reverse=True)
        position = self.text.find(first)
        while position >= 0:
            index = bisect.bisect_right(self.starts, position) - 1
            visit = self.visits[index]
            if all(w in visit.haystack for w in rest):
                yield visit
            following = index + 1
            if following == len(self.starts):
                return
            position = self.text.find(first, self.starts[following])


class Websites:
    """Searches history and bookmarks of the given profiles.

    History is read once (most visited first) when the launcher opens and filtered in memory: a case-insensitive
    LIKE over every row on each keystroke was most of the launcher's time.
    """

    def __init__(self, profile_dirs: list[Path]) -> None:
        """Read the history and bookmarks of each profile (missing files are skipped)."""
        self.history: dict[Path, _History] = {
            p: _History.of(_load_history(p / "History")) for p in profile_dirs if (p / "History").exists()
        }
        self.bookmarks = {p: _bookmarks(p) for p in profile_dirs}

    def _history(self, words: list[str], joined: str, now: float) -> list[Site]:
        found = []
        for profile, history in self.history.items():
            for candidates, visit in enumerate(history.containing(words), start=1):
                match = _match_lowered(words, joined, visit.title, visit.title_l, visit.url, visit.url_l)
                if match:
                    bonus = visit.weight + _recency(visit.last_visit, now)
                    found.append(Site(visit.url, visit.title or host_of(visit.url), match, bonus, profile))
                if candidates >= CANDIDATES:
                    break
        return found

    def _bookmarked(self, words: list[str], joined: str) -> list[Site]:
        return [
            Site(url, title, match, BOOKMARK_BONUS, profile, bookmarked=True)
            for profile, marks in self.bookmarks.items()
            for url, title in marks
            if (match := _match(words, joined, title, url))
        ]

    def search(self, query: str, limit: int = 6, now: float | None = None) -> list[Site]:
        """Pages matching every word, best first, at most PER_HOST per site."""
        words = query.lower().split()
        if not words or len(query.strip()) < SUGGEST_MIN_CHARS:
            return []
        joined, current = " ".join(words), time.time() if now is None else now
        best: dict[str, Site] = {}
        for site in self._history(words, joined, current) + self._bookmarked(words, joined):
            key = page_key(site.url)
            if not is_search_page(site.url) and (key not in best or best[key].score < site.score):
                best[key] = site
        ranked: list[Site] = []
        per_host: dict[str, int] = {}
        for site in sorted(best.values(), key=lambda s: (-s.score, len(s.url))):
            if per_host.get(site.host, 0) < PER_HOST:
                per_host[site.host] = per_host.get(site.host, 0) + 1
                ranked.append(site)
            if len(ranked) >= limit:
                break
        return ranked

    def favicon(self, site: Site) -> bytes | None:
        """PNG bytes of the site's favicon from the browser cache, or None."""
        parts = urllib.parse.urlsplit(site.url)
        root = f"{parts.scheme}://{parts.netloc}/"
        query = (
            "SELECT b.image_data FROM icon_mapping m JOIN favicon_bitmaps b ON b.icon_id = m.icon_id "
            "WHERE m.page_url IN (?, ?) AND length(b.image_data) > 0 ORDER BY m.page_url = ? DESC, "
            "abs(b.width - ?) LIMIT 1"
        )
        try:
            conn = _readonly(site.profile / "Favicons")
            try:
                row = conn.execute(query, (site.url, root, site.url, FAVICON_PX)).fetchone()
            finally:
                conn.close()
        except sqlite3.Error:
            return None
        return bytes(row[0]) if row else None
