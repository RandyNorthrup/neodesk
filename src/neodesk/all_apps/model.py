"""What the All applications grid shows: search, category, favourites-only, and the chosen sort."""

from collections.abc import Callable, Mapping, Sequence
from enum import StrEnum

from neodesk.desktop_entries import CATEGORY_GROUPS, OTHER, App
from neodesk.launcher.ranking import Usage
from neodesk.settings.backends.packages import PackageInfo

ALL = "All"
CATEGORIES = (ALL, *CATEGORY_GROUPS, OTHER)


class Sort(StrEnum):
    """Sort orders, in the order the sort menu lists them."""

    NAME = "Name A–Z"  # noqa: RUF001 - an en dash, as typeset
    NAME_DESC = "Name Z–A"  # noqa: RUF001
    MOST_USED = "Most used"
    RECENT = "Recently used"
    LARGEST = "Largest first"


def matches(app: App, query: str) -> bool:
    """Whether every word of ``query`` appears in the app's name, generic name, keywords or command."""
    words = query.lower().split()
    haystack = " ".join(text for text, _ in app.match_fields if text).lower()
    return all(w in haystack for w in words)


def visible(
    apps: Sequence[App], query: str, category: str, *, favorites_only: bool, favorites: Callable[[str], bool]
) -> list[App]:
    """Apps passing the search, the category chip and (on the Favorites side) being a favourite."""
    if category not in CATEGORIES:
        msg = f"unknown category {category!r}"
        raise ValueError(msg)
    return [
        a for a in apps if matches(a, query) and category in (ALL, a.group) and (not favorites_only or favorites(a.id))
    ]


def ordered(apps: Sequence[App], sort: Sort, usage: Usage, packages: Mapping[str, PackageInfo]) -> list[App]:
    """``apps`` in ``sort`` order; ties and unknown values fall back to the name."""
    by_name = sorted(apps, key=lambda a: a.name.lower())
    match sort:
        case Sort.NAME:
            return by_name
        case Sort.NAME_DESC:
            return sorted(apps, key=lambda a: a.name.lower(), reverse=True)
        case Sort.MOST_USED:
            return sorted(by_name, key=lambda a: -usage.counts.get(f"app:{a.id}", 0))
        case Sort.RECENT:
            return sorted(by_name, key=lambda a: -usage.last.get(f"app:{a.id}", 0.0))
        case Sort.LARGEST:

            def size(app: App) -> int:
                info = packages.get(app.filename)
                return -(info.size_bytes or 0) if info is not None else 0

            return sorted(by_name, key=size)
