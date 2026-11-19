"""Which files and folders are indexed, and walking a folder tree under those rules.

Indexed: everything below the indexed folders except
  - hidden names (starting with "."), as Finder and Spotlight hide them;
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
    from collections.abc import Iterator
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


def indexable(name: str) -> bool:
    """Whether a name may be indexed at all (hidden names are not)."""
    return not name.startswith(".")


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


def walk(top: str, root: Path, rules: Rules, folders: list[str]) -> Iterator[Entry]:
    """Entries below ``top`` (not ``top`` itself); folders that were descended into are appended to ``folders``.

    Entries are yielded as they are found so a large tree is never held in memory at once.
    """
    if str(top) != str(root):
        try:
            if not descend(top, set(os.listdir(top)), rules):
                return
        except OSError:
            return
    stack = [top]
    while stack:
        folder = stack.pop()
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
