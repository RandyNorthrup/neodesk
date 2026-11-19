"""Websites: typed addresses (AC-LAUNCH-2), privacy of suggestions (AC-LAUNCH-5/6), history and bookmarks."""

import json
import re
import socket
import sqlite3
import urllib.parse
from pathlib import Path

import pytest
from hypothesis import given
from hypothesis import strategies as st

from neodesk.launcher import sources_web

NOW = 1_800_000_000.0


@pytest.mark.parametrize(
    ("text", "url"),
    [
        ("github.com", "https://github.com"),
        ("localhost:3000", "http://localhost:3000"),
        ("192.168.1.1", "http://192.168.1.1"),
        ("https://x.org/a?b", "https://x.org/a?b"),
        ("docs.python.org/3/library", "https://docs.python.org/3/library"),
    ],
)
def test_web_addresses_are_recognised(text: str, url: str) -> None:
    assert sources_web.typed_address(text) == url


@pytest.mark.parametrize("text", ["notes.md", "setup.py", "hello world", "firefox", "config.toml"])
def test_file_names_and_words_are_not_addresses(text: str) -> None:
    assert sources_web.typed_address(text) is None


@pytest.fixture
def no_network(monkeypatch: pytest.MonkeyPatch) -> list[object]:
    attempts: list[object] = []

    def refuse(_sock: socket.socket, address: object) -> None:
        attempts.append(address)
        msg = "network access attempted"
        raise AssertionError(msg)

    monkeypatch.setattr(socket.socket, "connect", refuse)
    monkeypatch.setattr(socket, "create_connection", lambda *a, **_k: refuse(None, a))  # type: ignore[arg-type]
    return attempts


def test_disabled_suggestions_never_touch_the_network(no_network: list[object]) -> None:
    assert sources_web.suggestions("weather today", enabled=False) == []
    assert no_network == []


def test_real_fetch_path_is_blocked_by_the_guard(no_network: list[object]) -> None:
    """The guard is effective: with suggestions on, the real fetch reaches it (and the failure is swallowed)."""
    with pytest.raises(AssertionError, match="network access attempted"):
        sources_web.http_get(sources_web.SUGGEST_URL.format("x"), 1.0)
    assert no_network


def fetcher(body: bytes | Exception) -> sources_web.Fetch:
    def fetch(url: str, timeout: float) -> bytes:
        assert url.startswith(sources_web.SUGGEST_URL.split("{", 1)[0])
        assert timeout == sources_web.SUGGEST_TIMEOUT_S
        if isinstance(body, Exception):
            raise body
        return body

    return fetch


def test_suggestions_are_parsed_and_filtered() -> None:
    body = json.dumps(["weather", ["weather", "weather today", "weather radar", 5, "", "a", "b", "c"]]).encode()
    assert sources_web.suggestions("weather", enabled=True, fetch=fetcher(body)) == [
        "weather today",
        "weather radar",
        "a",
        "b",
    ]


@pytest.mark.parametrize(
    "body",
    [
        TimeoutError("slow"),
        OSError("refused"),
        b"<html>not json</html>",
        b'{"a": 1}',
        b'["q"]',
        b'["q", "x"]',
        b"[" + b'"x",' * 40000 + b'"x"]',  # larger than the size limit
    ],
)
def test_hostile_or_broken_endpoints_give_no_suggestions(body: bytes | Exception) -> None:
    assert sources_web.suggestions("weather", enabled=True, fetch=fetcher(body)) == []


def test_short_queries_are_not_sent() -> None:
    calls: list[str] = []

    def fetch(url: str, _timeout: float) -> bytes:
        calls.append(url)
        return b""

    assert sources_web.suggestions("w", enabled=True, fetch=fetch) == []
    assert calls == []


def make_profile(root: Path) -> Path:
    profile = root / "google-chrome" / "Default"
    profile.mkdir(parents=True)
    (root / "google-chrome" / "Local State").write_text(json.dumps({"profile": {"info_cache": {"Default": {}}}}))
    conn = sqlite3.connect(profile / "History")
    conn.execute(
        "CREATE TABLE urls (url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)"
    )
    recent = int((NOW + sources_web.CHROME_EPOCH_S) * sources_web.MICROSECONDS)
    rows = [
        ("https://github.com/", "GitHub", 200, 20, recent, 0),
        ("https://github.com/a", "GitHub repo a", 50, 0, recent, 0),
        ("https://github.com/b", "GitHub repo b", 40, 0, recent, 0),
        ("https://github.com/c", "GitHub repo c", 30, 0, recent, 0),
        ("https://www.google.com/search?q=github", "github - Google Search", 500, 0, recent, 0),
        ("https://hidden.example/github", "hidden github", 999, 0, recent, 1),
        ("https://docs.example.org/guide", "Guide", 1, 0, 0, 0),
    ]
    conn.executemany("INSERT INTO urls VALUES (?, ?, ?, ?, ?, ?)", rows)
    conn.commit()
    conn.close()
    bookmarks = {
        "roots": {
            "bookmark_bar": {
                "children": [
                    {"type": "url", "url": "https://wiki.example.org/github-tips", "name": "GitHub tips"},
                    {
                        "type": "folder",
                        "children": [{"type": "url", "url": "javascript:alert(1)", "name": "github js"}],
                    },
                ]
            }
        }
    }
    (profile / "Bookmarks").write_text(json.dumps(bookmarks))
    return profile


def test_history_and_bookmarks_are_ranked_and_capped(tmp_path: Path) -> None:
    profile = make_profile(tmp_path)
    assert sources_web.profiles(tmp_path) == [profile]
    sites = sources_web.Websites([profile]).search("github", now=NOW)
    urls = [s.url for s in sites]
    assert urls[0] == "https://github.com/"
    assert sum(1 for s in sites if s.host == "github.com") == sources_web.PER_HOST
    assert not any("google.com/search" in u or "hidden" in u or u.startswith("javascript") for u in urls)
    tips = next(s for s in sites if "wiki" in s.url)
    assert tips.bookmarked


def test_missing_browsers_mean_no_profiles(tmp_path: Path) -> None:
    assert sources_web.profiles(tmp_path) == []
    assert sources_web.Websites([]).search("github") == []


@pytest.mark.parametrize(
    "url",
    [
        "file:///etc/passwd",
        "https://evil.example/complete/search?q=x",
        "http://suggestqueries.google.com/complete/search?q=x",
    ],
)
def test_only_the_suggestion_endpoint_can_be_fetched(url: str) -> None:
    with pytest.raises(ValueError, match="refusing to fetch"):
        sources_web.http_get(url, 1.0)


URL_PARTS = st.text(alphabet="aZ09.-_~:@!$&'()*+,;=%/?#[] \t\nÄé", max_size=12)


@given(
    scheme=st.sampled_from(["http://", "https://", "HTTP://", "ftp://", "file://", " http://", ""]),
    userinfo=st.sampled_from(["", "user@", "u:p@"]),
    host=st.text(alphabet="abcXYZ09.-", min_size=0, max_size=10),
    port=st.sampled_from(["", ":8080", ":"]),
    rest=URL_PARTS,
)
def test_fast_url_split_agrees_with_urlsplit(scheme: str, userinfo: str, host: str, port: str, rest: str) -> None:
    url = f"{scheme}{userinfo}{host}{port}{rest}"
    try:
        parts = urllib.parse.urlsplit(url)
        expected = (parts.hostname or "", parts.path, parts.query)
    except ValueError as err:  # urlsplit refuses some malformed hosts; the fast path must refuse them the same way
        with pytest.raises(ValueError, match=re.escape(str(err))):
            sources_web._split.__wrapped__(url)
        return
    assert sources_web._split.__wrapped__(url) == expected


def test_fast_url_split_examples() -> None:
    split = sources_web._split.__wrapped__
    assert split("https://User:pw@WWW.Example.com:8443/a/b?q=1#frag") == ("www.example.com", "/a/b", "q=1")
    assert split("http://example.com#top?not-a-query") == ("example.com", "", "")
    assert split("https://example.com?x=1/2") == ("example.com", "", "x=1/2")
    assert split("http://[::1]:8000/x") == ("::1", "/x", "")  # brackets: urlsplit's path
    assert sources_web.page_key("https://www.example.com/a/?q#f") == "example.com/a?q"
