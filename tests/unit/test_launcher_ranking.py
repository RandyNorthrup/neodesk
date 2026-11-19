"""AC-LAUNCH-1: sections and ranking; the file-index notice; usage boosts."""

from pathlib import Path

import pytest

from neodesk.desktop_entries import App
from neodesk.indexer import store, walker
from neodesk.launcher import ranking


def app(name: str, generic: str = "", keywords: tuple[str, ...] = (), categories: tuple[str, ...] = ()) -> App:
    ident = name.lower().replace(" ", "-") + ".desktop"
    return App(
        ident,
        name,
        generic,
        "",
        keywords,
        name.lower().split()[0],
        categories,
        f"/usr/share/applications/{ident}",
        None,
    )


APPS = [app("Google Chrome", "Web Browser", ("internet",)), app("Calculator"), app("Text Editor", keywords=("notes",))]


@pytest.fixture
def sources(tmp_path: Path) -> ranking.Sources:
    home = tmp_path / "home"
    db = tmp_path / "index.db"
    s = store.Store(db)
    s.replace_all(
        [
            walker.Entry(str(home / "chrome-notes.txt"), "chrome-notes.txt", False, 0, 0),
            walker.Entry(str(home / "Projects"), "Projects", True, 0, 0),
            walker.Entry(str(home / "Projects" / "chrome-ext"), "chrome-ext", True, 0, 1),
        ]
    )
    s.set_state(store.IndexState.READY)
    s.close()
    return ranking.Sources(APPS, db, home, None, ranking.Usage(tmp_path / "usage.json"))


def titles(sections: ranking.Sections) -> list[str]:
    return [title for title, _ in sections]


def test_sections_in_order_with_app_as_top_hit(sources: ranking.Sources) -> None:
    sections = ranking.results("chrome", sources)
    assert titles(sections) == ["TOP HIT", "FOLDERS", "FILES", "WEB SEARCH"]
    assert sections[0][1][0].title == "Google Chrome", "an app wins close calls"
    assert [r.title for r in dict(sections)["FILES"]] == ["chrome-notes.txt"]
    assert dict(sections)["FILES"][0].detail == "~"
    assert dict(sections)["WEB SEARCH"][0].target == "https://www.google.com/search?q=chrome"


def test_app_keywords_and_generic_names_match(sources: ranking.Sources) -> None:
    assert dict(ranking.results("browser", sources))["TOP HIT"][0].title == "Google Chrome"
    assert dict(ranking.results("notes", sources))["TOP HIT"][0].title in {"Text Editor", "chrome-notes.txt"}


def test_calculator_and_addresses_take_the_top(sources: ranking.Sources) -> None:
    calc = ranking.results("2+2", sources)
    assert titles(calc)[0] == "CALCULATOR"
    assert calc[0][1][0].title == "4"
    assert "WEB SEARCH" not in titles(calc)
    site = ranking.results("github.com", sources)
    assert site[0] == ("TOP HIT", [site[0][1][0]])
    assert site[0][1][0].target == "https://github.com"


def test_suggestions_follow_the_web_search_row(sources: ranking.Sources) -> None:
    rows = dict(ranking.results("chr", sources, ["chrome download", "chromebook"]))["WEB SEARCH"]
    assert [r.title for r in rows] == ["chr", "chrome download", "chromebook"]
    assert [r.kind_label for r in rows] == ["Web search", "Suggestion", "Suggestion"]


def test_index_being_built_shows_a_notice_not_an_empty_list(tmp_path: Path, sources: ranking.Sources) -> None:
    building = tmp_path / "building.db"
    s = store.Store(building)
    s.set_state(store.IndexState.BUILDING)
    s.close()
    src = ranking.Sources(APPS, building, sources.home, None, sources.usage)
    files = dict(ranking.results("chrome", src))["FILES"]
    assert files[0].kind == "notice"
    assert "getting ready" in files[0].title


def test_usage_boost_reorders_and_persists(tmp_path: Path, sources: ranking.Sources) -> None:
    for _ in range(6):
        sources.usage.record("file:" + str(sources.home / "Projects" / "chrome-ext"))
    assert ranking.Usage(tmp_path / "usage.json").counts == sources.usage.counts
    folders = dict(ranking.results("chrome", sources))
    assert folders["TOP HIT"][0].title == "chrome-ext", "used often, it now beats the app"


def test_empty_query_has_no_results(sources: ranking.Sources) -> None:
    assert ranking.results("   ", sources) == []


def test_usage_file_is_capped(tmp_path: Path) -> None:
    usage = ranking.Usage(tmp_path / "u.json")
    usage.counts = {f"k{i}": i for i in range(ranking.USAGE_MAX_ENTRIES)}
    usage.record("new")
    assert len(usage.counts) == ranking.USAGE_KEEP


def test_corrupt_usage_file_means_no_counts(tmp_path: Path) -> None:
    (tmp_path / "u.json").write_text("{nope")
    assert ranking.Usage(tmp_path / "u.json").counts == {}


def test_app_groups() -> None:
    assert app("Files", categories=("System", "FileManager")).group == "System"
    assert app("Chrome", categories=("Network", "WebBrowser")).group == "Internet"
    assert app("Odd").group == "Other"
