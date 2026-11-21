"""AC-INDEX-2: what the indexer leaves out."""

import os
from pathlib import Path

import pytest

from neodesk.indexer import walker


def build(root: Path, files: list[str]) -> None:
    for rel in files:
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if not rel.endswith("/"):
            path.write_text("x")


def names(root: Path, excluded: set[Path] | None = None) -> tuple[set[str], list[str]]:
    rules = walker.Rules((root,), frozenset(str(p) for p in excluded or set()))
    folders: list[str] = []
    found = {str(Path(e.path).relative_to(root)) for e in walker.walk(str(root), root, rules, folders)}
    return found, folders


@pytest.fixture
def tree(tmp_path: Path) -> Path:
    build(
        tmp_path,
        [
            "notes.md",
            ".hidden",
            ".config/app.conf",
            "docs/report.pdf",
            "docs/.secret",
            "code/app/node_modules/lib/index.js",
            "code/app/main.py",
            "code/app/__pycache__/main.pyc",
            "venv/pyvenv.cfg",
            "venv/lib/site-packages/pkg.py",
            "build/CACHEDIR.TAG",
            "build/out.o",
            "cmake/CMakeCache.txt",
            "cmake/obj.o",
            "ninja/build.ninja",
            "private/diary.txt",
            "go/pkg/mod/x.go",
        ],
    )
    return tmp_path


def test_hidden_dependency_and_build_output_are_left_out(tree: Path) -> None:
    found, _ = names(tree)
    assert {"notes.md", "docs", "docs/report.pdf", "code/app/main.py", "private/diary.txt"} <= found
    assert not any(part.startswith(".") for f in found for part in Path(f).parts)
    assert "code/app/node_modules" in found, "the dependency folder itself is listed"
    assert "code/app/node_modules/lib" not in found
    assert "code/app/__pycache__/main.pyc" not in found
    for marker_folder in ("venv", "build", "cmake", "ninja"):
        assert marker_folder in found, f"{marker_folder} itself is listed"
        assert not any(f.startswith(marker_folder + "/") for f in found), f"{marker_folder} contents are not"


def test_configured_exclusions_drop_whole_subtrees(tree: Path) -> None:
    found, folders = names(tree, {tree / "private", tree / "go/pkg/mod"})
    assert not any(f == "private" or f.startswith("private/") for f in found), "the folder itself is left out too"
    assert "go/pkg/mod/x.go" not in found
    assert str(tree / "private") not in folders


def test_walked_folders_are_reported_for_watching(tree: Path) -> None:
    _, folders = names(tree)
    assert str(tree) in folders
    assert str(tree / "docs") in folders
    assert str(tree / "build") not in folders, "build output is not watched"


def test_depth_counts_folders_below_the_root(tmp_path: Path) -> None:
    build(tmp_path, ["a.txt", "x/y/b.txt"])
    rules = walker.Rules((tmp_path,), frozenset())
    depths = {Path(e.path).name: e.depth for e in walker.walk(str(tmp_path), tmp_path, rules, [])}
    assert depths == {"a.txt": 0, "x": 0, "y": 1, "b.txt": 2}


def test_walking_a_new_build_folder_yields_nothing(tmp_path: Path) -> None:
    build(tmp_path, ["proj/build/CACHEDIR.TAG", "proj/build/out.o"])
    rules = walker.Rules((tmp_path,), frozenset())
    assert list(walker.walk(str(tmp_path / "proj/build"), tmp_path, rules, [])) == []


def test_names_that_are_not_utf8_are_left_out(tmp_path: Path) -> None:
    """SQLite stores text; such a name used to stop the whole scan (UnicodeEncodeError in the insert)."""
    build(tmp_path, ["ok.txt", "dir/keep.txt"])
    for raw in (b"/bad-\xff.txt", b"/dir/bad-\xfe"):
        os.close(os.open(os.fsencode(tmp_path) + raw, os.O_CREAT | os.O_WRONLY, 0o644))
    found, _ = names(tmp_path)
    assert found == {"ok.txt", "dir", "dir/keep.txt"}
    assert walker.storable("Résumé")
    assert not walker.storable("bad-\udcff")


def test_each_folder_is_entered_before_it_is_read(tmp_path: Path) -> None:
    """The service watches a folder when it is entered, so nothing created while the walk runs is missed."""
    build(tmp_path, ["a/x.txt", "build/CACHEDIR.TAG", "node_modules/m/y.js", ".hidden/z"])
    rules = walker.Rules((tmp_path,), frozenset())
    entered: list[str] = []

    def enter(folder: str) -> None:
        entered.append(folder)
        if folder == str(tmp_path / "a"):
            (tmp_path / "a" / "late.txt").write_text("x")  # created after entering, before reading: listed

    folders: list[str] = []
    found = {Path(e.path).name for e in walker.walk(str(tmp_path), tmp_path, rules, folders, enter)}
    assert "late.txt" in found
    assert sorted(entered) == sorted(str(tmp_path / f) for f in ("", "a", "build")), "build is read to find out"
    assert sorted(folders) == sorted(str(tmp_path / f) for f in ("", "a"))


def test_root_lookup_and_exclusion_matching() -> None:
    rules = walker.Rules((Path("/h"), Path("/data")), frozenset({"/h/private"}))
    assert rules.root_of("/h/a") == Path("/h")
    assert rules.root_of("/data") == Path("/data")
    assert rules.root_of("/hx/a") is None
    assert rules.is_excluded("/h/private/x")
    assert not rules.is_excluded("/h/privateer")
