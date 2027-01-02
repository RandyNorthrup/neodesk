# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The daily look at the projects NeoDesk is built on, and the authorship of what NeoDesk gives them."""

from __future__ import annotations

import importlib.util
import re
import sys
import tomllib
import urllib.error
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

if TYPE_CHECKING:
    from types import ModuleType

ROOT = Path(__file__).parents[2]
NOW = datetime(2027, 1, 10, 6, 0, tzinfo=UTC)
TOMORROW = datetime(2027, 1, 11, 6, 0, tzinfo=UTC)
CONFIG: dict[str, Any] = {
    "project": [
        {"name": "Hub", "github": "them/hub", "loaded": "newest", "versions": r"^v(\d.*)$", "words": ["wayland"]},
        {
            "name": "Lab",
            "gitlab": "lab.example/group/lab",
            "loaded": "newest",
            "versions": r"^lab-(.*)$",
            "tests": "rc",
        },
    ],
    "reports": {"by": "Us", "also": ["them/other"]},
}


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("upstreams", ROOT / "packaging/repo/upstreams.py")
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["upstreams"] = module
    spec.loader.exec_module(module)
    return module


upstreams = _load()


def _pull(title: str, opened: str, merged: str | None = None) -> dict[str, Any]:
    url = f"https://github.com/them/hub/pull/{abs(hash(title)) % 1000}"
    return {"title": title, "created_at": opened, "merged_at": merged, "updated_at": merged or opened, "html_url": url}


def _comment(who: str, when: str, *, liked_by: str = "", kind: str = "User") -> dict[str, Any]:
    liked = [{"user": {"login": liked_by}}] if liked_by else []
    author = {"__typename": kind, "login": who}
    return {"author": author, "createdAt": when, "url": "https://github.com/c", "reactions": {"nodes": liked}}


def _report(repository: str, title: str, *comments: dict[str, Any], closed: bool = False) -> dict[str, Any]:
    where = {"nameWithOwner": repository}
    return {"title": title, "closed": closed, "repository": where, "comments": {"nodes": list(comments)}}


class Servers:
    """GitHub and a GitLab server, as far as the script asks them."""

    def __init__(self) -> None:
        self.releases = [{"tag_name": "v1.9", "prerelease": False}, {"tag_name": "nightly", "prerelease": True}]
        self.pulls = [_pull("wayland: old", "2027-01-08T00:00:00Z"), _pull("docs", "2027-01-08T00:00:00Z")]
        self.tags = [{"name": "lab-2.0-rc1"}, {"name": "lab-1.5"}]
        self.reports: list[dict[str, Any]] = []
        self.down = "nobody"

    def fetch(self, url: str, body: dict[str, Any] | None = None) -> Any:  # noqa: ANN401 - as the script's own
        if body is not None:
            found = {"pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": self.reports}
            return {"data": {"search": found}}
        if self.down in url:
            reason = "no route"
            raise urllib.error.URLError(reason)
        if "lab.example" in url:
            return self.tags
        kind = url.removeprefix("https://api.github.com/repos/them/hub/").partition("?")[0]
        return {"releases": self.releases, "tags": [], "pulls": self.pulls}[kind]


@pytest.fixture
def servers(monkeypatch: pytest.MonkeyPatch) -> Servers:
    fake = Servers()
    monkeypatch.setattr(upstreams, "fetch", fake.fetch)
    return fake


def test_the_list_knows_where_every_version_is_written() -> None:
    config = tomllib.loads((ROOT / "packaging/repo/upstreams.toml").read_text(encoding="utf-8"))
    for project in config["project"]:
        assert sum(key in project for key in ("github", "gitlab", "crate")) == 1, project["name"]
        assert sum(key in project for key in ("ours", "arch", "loaded")) == 1, project["name"]
        if "ours" in project:
            assert upstreams.ours(project), project["name"]
    names = [project["name"] for project in config["project"]]
    assert len(names) == len(set(names))


def test_versions_are_sorted_as_versions() -> None:
    names = ["11.10-280", "2.0", "1.10", "11.10-279.1", "2.0-rc1", "1.9", "2.0-rc2", "11.10-279"]
    ordered = sorted(names, key=lambda name: upstreams.Version(name).order)
    assert ordered == ["1.9", "1.10", "2.0-rc1", "2.0-rc2", "2.0", "11.10-279", "11.10-279.1", "11.10-280"]


@pytest.mark.usefixtures("servers")
def test_the_first_report_has_everything_and_no_news() -> None:
    text, news = upstreams.report(CONFIG, "", NOW)
    assert news == ""
    assert "| Hub | newest | 1.9 |  |" in text
    assert "| Lab | newest | 1.5 | 2.0-rc1 |" in text
    assert "wayland: old" in text
    assert "docs" not in text, "a title without one of the words"
    assert upstreams.report(CONFIG, text, TOMORROW)[1] == "", "nothing happened since"


def test_only_what_is_new_is_news(servers: Servers) -> None:
    text, _ = upstreams.report(CONFIG, "", NOW)
    servers.releases.insert(0, {"tag_name": "v1.10", "prerelease": False})
    servers.pulls.insert(0, _pull("wayland: [new] from @somebody", "2027-01-09T00:00:00Z", "2027-01-10T09:00:00Z"))
    servers.reports = [
        _report("them/other", "It crashes", _comment("dev", "2027-01-10T10:00:00Z")),
        _report("them/hub", "Done", _comment("dev", "2027-01-10T10:00:00Z"), closed=True),
        _report("them/hub", "Ours came last", _comment("Us", "2027-01-10T10:00:00Z")),
        _report("them/hub", "We liked it", _comment("dev", "2027-01-10T10:00:00Z", liked_by="Us")),
        _report("somebody/else", "Not about NeoDesk", _comment("dev", "2027-01-10T10:00:00Z")),
    ]
    text, news = upstreams.report(CONFIG, text, TOMORROW)
    lines = news.splitlines()
    assert lines[:3] == [
        "### Answers to our reports",
        "- Jan 10, dev: [It crashes](https://redirect.github.com/c)",
        "- Jan 10, dev: [Done](https://redirect.github.com/c)",
    ]
    assert "- New version **1.10**" in lines
    assert any(
        r"merged: [wayland: \[new\] from @" + "\u200b" + "somebody](https://redirect.github.com/" in x for x in lines
    )
    assert "old" not in news
    for title in ("came last", "liked", "Not about"):
        assert title not in news + text
    waiting = text.partition("## Who waits")[2].partition("\n## ")[0]
    assert "It crashes" in waiting
    assert "Done" not in waiting
    assert upstreams.report(CONFIG, text, TOMORROW)[1] == ""


def test_the_first_test_version_is_news(servers: Servers) -> None:
    text, _ = upstreams.report(CONFIG, "", NOW)
    servers.releases.insert(0, {"tag_name": "v2.0-beta", "prerelease": True})
    text, news = upstreams.report(CONFIG, text, TOMORROW)
    assert news.splitlines() == ["### Hub", "- New test version **2.0-beta**"]
    assert upstreams.report(CONFIG, text, TOMORROW)[1] == ""


def test_a_bot_does_not_answer_a_question_to_us(servers: Servers) -> None:
    asked, by_bot = "2027-01-09T10:00:00Z", "2027-01-09T11:00:00Z"
    bot = _comment("stale", by_bot, kind="Bot")
    servers.reports = [
        _report("them/hub", "Which version?", _comment("dev", asked), bot),
        _report("them/hub", "We said it", _comment("Us", asked), bot),
        _report("them/hub", "Only a bot", bot),
        {**_report("them/hub", "Reviewed", _comment("Us", asked)), "reviews": {"nodes": [_comment("dev", by_bot)]}},
    ]
    waiting = upstreams.report(CONFIG, "", NOW)[0].partition("## Who waits")[2].partition("\n## ")[0]
    assert [line for line in waiting.splitlines() if line.startswith("- ")] == [
        "- Jan 09, dev: [Reviewed](https://redirect.github.com/c)",
        "- Jan 09, dev: [Which version?](https://redirect.github.com/c)",
    ]


def test_a_project_that_does_not_answer_is_asked_again_for_the_time_missed(servers: Servers) -> None:
    text, _ = upstreams.report(CONFIG, "", NOW)
    servers.down = "them/hub"
    servers.releases.insert(0, {"tag_name": "v1.10", "prerelease": False})
    servers.pulls.insert(0, _pull("wayland: missed", "2027-01-10T09:00:00Z"))
    text, news = upstreams.report(CONFIG, text, TOMORROW)
    assert news == ""
    assert "| Hub | newest | did not answer" in text
    assert "| Lab | newest | 1.5 |" in text
    servers.down = "nobody"
    _, news = upstreams.report(CONFIG, text, TOMORROW + timedelta(days=1))
    assert news.splitlines()[:2] == ["### Hub", "- New version **1.10**"]
    assert "missed" in news
    assert "old" not in news


def test_github_can_tell_who_wrote_our_patches() -> None:
    """An address GitHub doesn't know costs the author the credit when another project takes the patch."""
    lines = re.compile(
        r"^(?:From|Signed-off-by|Co-authored-by|Author): (.*(?:NeoDesk|Northrup).*)$", re.MULTILINE | re.IGNORECASE
    )
    known = re.compile(
        r"Randy Northrup <(?:randy\.northrup@gmail\.com|122551425\+RandyNorthrup@users\.noreply\.github\.com)>"
    )
    patches = [path for path in (ROOT / "packaging").rglob("*") if path.suffix in {".patch", ".mypatch"}]
    ours = {
        f"{patch.name}: {author}"
        for patch in patches
        for author in lines.findall(patch.read_text(encoding="utf-8", errors="replace"))
    }
    assert len(ours) > 50, "the patches are somewhere else"
    assert {line for line in ours if not known.fullmatch(line.partition(": ")[2].strip())} == set()


def test_no_address_of_a_domain_that_is_not_ours() -> None:
    """NeoDesk has no domain: neodesk.dev and neodesk.org belong to somebody else."""
    domain = re.compile(r"(?:@|https?://(?:[\w-]+\.)*)neodesk\.(?:dev|org|com|net|io|app|os|local)\b")
    suffixes = {".patch", ".md", ".rs", ".py", ".toml", ".yml", ".sh", ".xml", ".desktop", ".service"}
    skipped = {"AGENTS.md", "test_upstreams.py", "drills.py"}
    found = []
    for top in ("crates", "data", "docs", "packaging", "tests", ".github"):
        for path in (ROOT / top).rglob("*"):
            if path.is_file() and path.name not in skipped and (path.suffix in suffixes or path.name == "PKGBUILD"):
                text = path.read_text(encoding="utf-8", errors="replace")
                found += [f"{path.relative_to(ROOT)}: {name}" for name in domain.findall(text)]
    assert found == []
