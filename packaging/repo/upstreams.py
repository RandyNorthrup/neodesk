#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Follow the projects NeoDesk is built on (`upstreams.toml`): new versions, changes, and answers to our reports.

usage: upstreams.py <the issue's text now> <its new text> <what is new>

`.github/workflows/upstreams.yml` runs this every day and keeps the result in one issue. That issue's text also holds
what was known the day before, so that only what is new since then goes into the third file, which stays empty when
nothing is. A project that does not answer is shown as such and asked again the next day, for the time missed too.
"""

import json
import os
import re
import sys
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
CONFIG = Path(__file__).with_name("upstreams.toml")
GITHUB = "https://api.github.com"
TIMEOUT_S = 60
PAGE = 100
# Most pages read of one list: a project can have thousands of pull requests a week.
PAGES = 10
SHOWN_DAYS = 14
# Most lines of one project: an issue's text may have 65,536 characters.
SHOWN_CHANGES = 25
KNOWN = re.compile(r"^<!-- known: (\{.*\}) -->$", re.MULTILINE)
# A link through this address leaves no note in the other project's issue.
QUIET_GITHUB = "https://redirect.github.com/"

INTRO = """\
The projects NeoDesk is built on, renewed every day by `.github/workflows/upstreams.yml` from \
`packaging/repo/upstreams.toml`. Anything new comes as a comment here. Worth doing for each: take a new version or \
a good fix early, and answer whoever asks us something.
"""


@dataclass(frozen=True)
class Version:
    """A version of a project."""

    name: str
    test: bool = False

    @property
    def order(self) -> tuple[list[int], bool, list[int]]:
        """Sorts versions: 1.9 before 1.10, and 2.0-rc1 before 2.0."""
        release, candidate, number = re.match(r"([\d.-]*\d)[-.]?([A-Za-z]*)(.*)", self.name + " ").groups()  # type: ignore[union-attr]
        return _numbers(release), not candidate, _numbers(number)


@dataclass(frozen=True)
class Change:
    """A commit, or a pull request that was opened or merged."""

    when: datetime
    what: str
    title: str
    url: str

    def line(self) -> str:
        """It as an item of a list."""
        return f"- {self.when:%b %d}, {self.what}: [{plain(self.title)}]({quiet(self.url)})"


@dataclass
class Found:
    """What a project's server said about it."""

    ours: str = ""
    versions: list[Version] = field(default_factory=list)
    changes: list[Change] = field(default_factory=list)
    behind: int = 0
    problem: str = ""

    def newest(self, *, test: bool) -> Version | None:
        """The newest version, or the newest test version when that is ahead of it."""
        of_kind = [version for version in self.versions if version.test == test]
        best = max(of_kind, key=lambda version: version.order, default=None)
        if not test or best is None:
            return best
        release = self.newest(test=False)
        return best if release is None or best.order > release.order else None


def _numbers(text: str) -> list[int]:
    return [int(number) for number in re.findall(r"\d+", text)]


def plain(title: str) -> str:
    """Somebody else's title as plain text: no formatting, and no notification for a name in it."""
    return re.sub(r"([\\`*_\[\]<>~|])", r"\\\1", " ".join(title.split())).replace("@", "@\u200b")


def quiet(url: str) -> str:
    """`url` in a form that leaves no note in the other project."""
    return url.replace("https://github.com/", QUIET_GITHUB, 1)


def moment(text: str) -> datetime:
    """A server's time."""
    return datetime.fromisoformat(text).astimezone(UTC)


def fetch(url: str, body: dict[str, Any] | None = None) -> Any:  # noqa: ANN401 - whatever JSON the server answers
    """The JSON at `url`. GitHub gets the workflow's token, nobody else does."""
    headers = {"User-Agent": "neodesk-upstreams", "Accept": "application/json"}
    token = os.environ.get("GH_TOKEN", "")
    if token and url.startswith(f"{GITHUB}/"):
        headers["Authorization"] = f"Bearer {token}"
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(url, data=data, headers=headers)  # noqa: S310 - https, from the list
    with urllib.request.urlopen(request, timeout=TIMEOUT_S) as answer:  # noqa: S310
        return json.loads(answer.read())


def pages(url: str, since: datetime, time_key: str) -> list[dict[str, Any]]:
    """The entries of a list that is sorted by `time_key`, newest first, back to `since` or for `PAGES` pages."""
    entries: list[dict[str, Any]] = []
    for number in range(1, PAGES + 1):
        page = fetch(f"{url}&per_page={PAGE}&page={number}")
        entries += [entry for entry in page if moment(entry[time_key]) >= since]
        if len(page) < PAGE or moment(page[-1][time_key]) < since:
            break
    return entries


def requests_of(entries: list[dict[str, Any]], words: list[str], since: datetime, url_key: str) -> list[Change]:
    """The pull requests with one of `words` in their title that were opened or merged after `since`."""
    changes = []
    for entry in entries:
        if words and not any(word.lower() in entry["title"].lower() for word in words):
            continue
        for what, key in (("merged", "merged_at"), ("opened", "created_at")):
            if entry[key] and moment(entry[key]) >= since:
                changes.append(Change(moment(entry[key]), what, entry["title"], entry[url_key]))
                break
    return changes


def ask_github(project: dict[str, Any], found: Found, since: datetime) -> None:
    """Fill `found` from GitHub."""
    at = f"{GITHUB}/repos/{project['github']}"
    if "versions" in project:
        releases = [(entry["tag_name"], entry["prerelease"]) for entry in fetch(f"{at}/releases?per_page={PAGE}")]
        tags = [(entry["name"], False) for entry in fetch(f"{at}/tags?per_page={PAGE}")]
        known = {name for name, _ in releases}
        found.versions = versions_of(project, releases + [tag for tag in tags if tag[0] not in known])
    elif "ours" in project:
        newer = fetch(f"{at}/compare/{found.ours}...HEAD?per_page={PAGE}")
        found.behind = newer["ahead_by"]
    if "words" in project:
        pulls = pages(f"{at}/pulls?state=all&sort=updated&direction=desc", since, "updated_at")
        found.changes = requests_of(pulls, project["words"], since, "html_url")


def ask_gitlab(project: dict[str, Any], found: Found, since: datetime) -> None:
    """Fill `found` from a GitLab server."""
    server, _, path = project["gitlab"].partition("/")
    at = f"https://{server}/api/v4/projects/{urllib.parse.quote(path, safe='')}"
    if "versions" in project:
        tags = fetch(f"{at}/repository/tags?order_by=updated&sort=desc&per_page={PAGE}")
        found.versions = versions_of(project, [(tag["name"], False) for tag in tags])
    if "words" in project:
        listing = f"{at}/merge_requests?scope=all&state=all&order_by=updated_at&updated_after={since:%Y-%m-%dT%H:%MZ}"
        # Asked for word by word: a busy project has hundreds of requests a week, with long texts.
        searches = [f"&in=title&search={urllib.parse.quote(word)}" for word in project["words"]] or [""]
        by_url = {
            entry["web_url"]: entry for search in searches for entry in pages(listing + search, since, "updated_at")
        }
        found.changes = requests_of(list(by_url.values()), project["words"], since, "web_url")


def ask_crates(project: dict[str, Any], found: Found) -> None:
    """Fill `found` from crates.io."""
    versions = fetch(f"https://crates.io/api/v1/crates/{project['crate']}")["versions"]
    found.versions = versions_of(project, [(entry["num"], False) for entry in versions if not entry["yanked"]])


def versions_of(project: dict[str, Any], tags: list[tuple[str, bool]]) -> list[Version]:
    """The versions among `tags`, each with whether its server calls it a test version."""
    versions = []
    for tag, test in tags:
        match = re.fullmatch(project.get("versions", "(.+)"), tag)
        if match:
            name = match.group(1)
            versions.append(Version(name, test or bool("tests" in project and re.search(project["tests"], name))))
    return versions


def ours(project: dict[str, Any]) -> str:
    """The version that NeoDesk has of a project."""
    if "ours" in project:
        path, expression = project["ours"]
        match = re.search(expression, (ROOT / path).read_text(encoding="utf-8"), re.MULTILINE)
        if match is None:
            sys.exit(f"upstreams: {path} has no version of {project['name']}: {expression}")
        return str(match.group(1))
    if "arch" in project:
        return str(fetch(f"https://archlinux.org/packages/{project['arch']}/json/")["pkgver"])
    return ""


def ask(project: dict[str, Any], since: datetime) -> Found:
    """Everything about one project."""
    found = Found()
    try:
        found.ours = ours(project)
        if "github" in project:
            ask_github(project, found, since)
        elif "gitlab" in project:
            ask_gitlab(project, found, since)
        else:
            ask_crates(project, found)
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as error:
        found.problem = f"{type(error).__name__}: {error}"
    found.changes.sort(key=lambda change: change.when, reverse=True)
    return found


@dataclass(frozen=True)
class Answer:
    """The last word of somebody else on a report or pull request of ours."""

    when: datetime
    who: str
    title: str
    url: str
    closed: bool

    def line(self) -> str:
        """It as an item of a list."""
        return f"- {self.when:%b %d}, {plain(self.who)}: [{plain(self.title)}]({quiet(self.url)})"


ANSWERS = """query($what: String!, $after: String) {
  search(type: ISSUE, first: 50, after: $after, query: $what) {
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on Issue { title closed repository { nameWithOwner } comments(last: 20) { nodes { ...said } } }
      ... on PullRequest {
        title closed repository { nameWithOwner } comments(last: 20) { nodes { ...said } }
        reviews(last: 20) { nodes { author { __typename login } createdAt url ...liked } }
      }
    }
  }
}
fragment said on IssueComment { author { __typename login } createdAt url ...liked }
fragment liked on Reactable { reactions(last: 20) { nodes { user { login } } } }"""


def ask_answers(config: dict[str, Any], since: datetime) -> list[Answer]:
    """Answers of others to our reports: the open ones, and the closed ones answered after `since`.

    A reaction of ours takes an answer off the list.
    """
    by = config["reports"]["by"]
    followed = {project["github"] for project in config["project"] if "github" in project} | set(
        config["reports"]["also"]
    )
    answers = []
    after = None
    while True:
        asked = {"query": ANSWERS, "variables": {"what": f"author:{by} -user:{by} sort:updated-desc", "after": after}}
        answer = fetch(f"{GITHUB}/graphql", asked)
        if answer.get("errors"):
            sys.exit(f"upstreams: GitHub did not answer about our reports: {answer['errors']}")
        found = answer["data"]["search"]
        for report in found["nodes"]:
            if report["repository"]["nameWithOwner"] in followed:
                last = last_word(report, by)
                if last is not None and (not last.closed or last.when >= since):
                    answers.append(last)
        if not found["pageInfo"]["hasNextPage"]:
            return sorted(answers, key=lambda answer: answer.when, reverse=True)
        after = found["pageInfo"]["endCursor"]


def last_word(report: dict[str, Any], by: str) -> Answer | None:
    """The last comment of a person on `report`, when `by` has neither written it nor reacted to it.

    A bot answers nobody: what a person asked before it still waits.
    """
    ghost = {"__typename": "User", "login": "ghost"}
    said = report["comments"]["nodes"] + report.get("reviews", {"nodes": []})["nodes"]
    people = [(comment, comment["author"] or ghost) for comment in said]
    people = [(comment, author) for comment, author in people if author["__typename"] != "Bot"]
    if not people:
        return None
    last, author = max(people, key=lambda said_by: moment(said_by[0]["createdAt"]))
    liked = any((reaction["user"] or {}).get("login") == by for reaction in last["reactions"]["nodes"])
    if author["login"] == by or liked:
        return None
    return Answer(moment(last["createdAt"]), author["login"], report["title"], last["url"], report["closed"])


def row(project: dict[str, Any], found: Found) -> str:
    """A project's line in the table of versions."""
    have = found.ours if "ours" in project else f"Arch's {found.ours}" if "arch" in project else project["loaded"]
    if found.problem:
        return f"| {project['name']} | {have} | did not answer ({plain(found.problem)}) | |"
    newest = found.newest(test=False)
    test = found.newest(test=True)
    if "versions" not in project and "crate" not in project:
        behind = f"**{found.behind} commits ahead**" if found.behind else "the same" if "ours" in project else ""
        return f"| {project['name']} | {have[:12] if 'ours' in project else have} | {behind} | |"
    name = newest.name if newest else ""
    if newest and found.ours and newest.order > Version(found.ours).order:
        name = f"**{name}**"
    return f"| {project['name']} | {have} | {name} | {test.name if test else ''} |"


def news_of(found: Found, before: dict[str, str]) -> list[str]:
    """What is new about a project since `before`, which is empty in the first report: lines for a comment."""
    lines = []
    for kind, test in (("version", False), ("test", True)):
        newest = found.newest(test=test)
        if newest and before and before.get(kind) != newest.name:
            have = f" (NeoDesk has {found.ours})" if found.ours else ""
            lines.append(f"- New {'test ' if test else ''}version **{newest.name}**{have}")
    since = moment(before["since"]) if "since" in before else datetime.max.replace(tzinfo=UTC)
    return lines + listed([change for change in found.changes if change.when > since])


def listed(changes: list[Change]) -> list[str]:
    """The lines of `changes`, at most `SHOWN_CHANGES`."""
    more = len(changes) - SHOWN_CHANGES
    return [change.line() for change in changes[:SHOWN_CHANGES]] + ([f"- and {more} more"] if more > 0 else [])


def known_of(found: Found, before: dict[str, str], now: datetime) -> dict[str, str]:
    """What to remember about a project until the next run."""
    if found.problem:
        return before
    known = {"since": now.isoformat(timespec="seconds")}
    for kind, test in (("version", False), ("test", True)):
        newest = found.newest(test=test)
        if newest:
            known[kind] = newest.name
        elif kind in before:
            known[kind] = before[kind]
    return known


def report(config: dict[str, Any], text: str, now: datetime) -> tuple[str, str]:
    """The issue's new text and what is new since `text`, its text now."""
    match = KNOWN.search(text)
    known: dict[str, dict[str, str]] = json.loads(match.group(1)) if match else {}
    shown_since = now - timedelta(days=SHOWN_DAYS)
    table = ["| Project | NeoDesk has | Newest | Newest test version |", "|---|---|---|---|"]
    changes: list[str] = []
    news: list[str] = []
    for project in config["project"]:
        name = project["name"]
        before = known.get(name, {})
        found = ask(project, min(shown_since, moment(before["since"])) if before else shown_since)
        table.append(row(project, found))
        lines = news_of(found, before)
        if lines:
            news += [f"### {name}", *lines, ""]
        shown = [change for change in found.changes if change.when >= shown_since]
        if shown:
            summary = f"<summary>{name}: {len(shown)}</summary>"
            changes += ["<details>", summary, "", *listed(shown), "", "</details>"]
        known[name] = known_of(found, before, now)
    answers = ask_answers(config, shown_since)
    before = known.get("answers", {})
    if before:
        fresh = [answer.line() for answer in answers if answer.when > moment(before["since"])]
        news = ["### Answers to our reports", *fresh, "", *news] if fresh else news
    known["answers"] = {"since": now.isoformat(timespec="seconds")}
    waiting = [answer.line() for answer in answers if not answer.closed] or ["Nobody."]
    parts = [
        INTRO,
        "## Versions\n\n" + "\n".join(table) + "\n",
        "## Who waits for a word from us\n\nThe last word on these open reports of ours is somebody else's. An answer"
        " or a reaction to it takes a report off this list.\n\n" + "\n".join(waiting) + "\n",
        f"## Opened or merged in the last {SHOWN_DAYS} days\n\n" + "\n".join(changes) + "\n",
        f"<!-- known: {json.dumps(known)} -->\n",
    ]
    return "\n".join(parts), "\n".join(news)


def main() -> None:
    """Read the issue's text and write its new text and the news."""
    old, new, news = (Path(name) for name in sys.argv[1:4])
    config = tomllib.loads(CONFIG.read_text(encoding="utf-8"))
    text, fresh = report(config, old.read_text(encoding="utf-8"), datetime.now(UTC))
    new.write_text(text, encoding="utf-8")
    news.write_text(fresh, encoding="utf-8")


if __name__ == "__main__":
    main()
