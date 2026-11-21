"""Which files and folders are indexed, and walking a folder tree under those rules.

Indexed: everything below the indexed folders except
  - hidden names (starting with "."), as Finder and Spotlight hide them;
  - names that are not UTF-8 (the index stores text);
  - dependency and cache folders by name (``node_modules``, ``__pycache__``, ``site-packages``);
  - generated build output, recognised by the marker files build tools leave in it (``CACHEDIR.TAG``, the standard
    cache-directory tag; ``build.ninja``; ``CMakeCache.txt``; ``pyvenv.cfg`` for virtualenvs) — the folder itself
    is listed, its contents are not;
  - configured exclusions and the Go module cache (whole subtrees).
"""

import os
from dataclasses import dataclass
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator
    from pathlib import Path

SKIP_NAMES = frozenset({"node_modules", "__pycache__", "site-packages"})
SKIP_MARKERS = frozenset({"CACHEDIR.TAG", "build.ninja", "CMakeCache.txt", "pyvenv.cfg"})


@dataclass(frozen=True)
class Entry:
    """One indexed file or folder."""

    path: str
    name: str
    is_dir: bool
    mtime: float
    depth: int  # folders below the indexed root it was found under


@dataclass(frozen=True)
class Rules:
    """The roots to index and the subtrees to leave out."""

    roots: tuple[Path, ...]
    excluded: frozenset[str]  # absolute, normalised paths

    def is_excluded(self, path: str) -> bool:
        """Whether ``path`` is an excluded folder or inside one."""
        return any(path == ex or path.startswith(ex + os.sep) for ex in self.excluded)

    def root_of(self, path: str) -> Path | None:
        """The indexed root containing ``path``."""
        return next((r for r in self.roots if path == str(r) or path.startswith(str(r) + os.sep)), None)

    def is_root(self, path: str) -> bool:
        """Whether ``path`` is one of the indexed roots (their own contents are always indexed)."""
        return any(path == str(r) for r in self.roots)


def storable(text: str) -> bool:
    """Whether a path or name is UTF-8, so the index (SQLite text) can hold it.

    Python decodes names that are not UTF-8 with lone surrogates, which SQLite refuses: one such file used to stop
    the whole scan, leaving the index "building" for good.
    """
    if text.isascii():
        return True
    try:
        text.encode()
    except UnicodeEncodeError:
        return False
    return True


def indexable(name: str) -> bool:
    """Whether a name may be indexed at all (hidden names are not, nor names that are not UTF-8)."""
    return not name.startswith(".") and storable(name)


def descend(path: str, names: set[str], rules: Rules) -> bool:
    """Whether to index inside a folder, given the names it contains."""
    return (
        os.path.basename(path) not in SKIP_NAMES
        and not rules.is_excluded(path)
        and not SKIP_MARKERS.intersection(names)
    )


def make_entry(path: str, is_dir: bool, mtime: float, root: Path) -> Entry:  # noqa: FBT001 - mirrors stat fields
    """The Entry for ``path`` found under ``root``."""
    depth = path[len(str(root)) :].count(os.sep) - 1
    return Entry(path, os.path.basename(path), is_dir, mtime, depth)


def _children(folder: str, rules: Rules) -> list[os.DirEntry[str]] | None:
    """Indexable, non-excluded entries of ``folder``; None if it cannot be read."""
    try:
        with os.scandir(folder) as it:
            return [c for c in it if indexable(c.name) and not (rules.excluded and rules.is_excluded(c.path))]
    except OSError:
        return None


def _listed_descends(top: str, rules: Rules) -> bool:
    """Whether to walk into ``top`` at all: every name it holds (hidden ones too) is checked for build markers."""
    try:
        return descend(top, set(os.listdir(top)), rules)
    except OSError:
        return False


def walk(
    top: str, root: Path, rules: Rules, folders: list[str], enter: Callable[[str], object] | None = None
) -> Iterator[Entry]:
    """Entries below ``top`` (not ``top`` itself); folders that were descended into are appended to ``folders``.

    Entries are yielded as they are found so a large tree is never held in memory at once. ``enter`` is called with
    each folder before it is read, so a watch set up there misses no change the listing does not already hold (a
    folder entered and then found to be build output is not appended to ``folders``).
    """
    if str(top) != str(root) and not _listed_descends(top, rules):
        return
    stack = [top]
    while stack:
        folder = stack.pop()
        if folder != top and os.path.basename(folder) in SKIP_NAMES:
            continue  # never descended into, whatever it holds: not read, not entered
        if enter is not None:
            enter(folder)
        children = _children(folder, rules)
        if children is None or (folder != top and not descend(folder, {c.name for c in children}, rules)):
            continue
        folders.append(folder)
        for child in children:
            try:
                is_dir = child.is_dir(follow_symlinks=False)
                mtime = child.stat(follow_symlinks=False).st_mtime
            except OSError:
                continue
            yield make_entry(child.path, is_dir, mtime, root)
            if is_dir:
                stack.append(child.path)
