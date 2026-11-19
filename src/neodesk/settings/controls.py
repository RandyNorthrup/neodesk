"""The building blocks of every Settings page: declarative controls bound to a backend.

A control says what it shows and how it reads and writes its value; the page renders it (switch, menu, slider,
text field, list, button or read-only value), labels it for assistive technology, and re-reads the value when the
page is shown so a change made elsewhere is visible. A setter that cannot apply the value raises SettingError; the
page shows the message and puts the control back to the real current value.
"""

from collections.abc import Callable, Sequence
from dataclasses import dataclass, field


class SettingError(ValueError):
    """The value was not applied; the message is shown to the user."""


@dataclass(frozen=True)
class Toggle:
    """An on/off switch."""

    label: str
    get: Callable[[], bool]
    set: Callable[[bool], None]
    description: str = ""


@dataclass(frozen=True)
class Choice:
    """One of a fixed list of options: (value, label) pairs."""

    label: str
    options: Callable[[], Sequence[tuple[str, str]]]
    get: Callable[[], str]
    set: Callable[[str], None]
    description: str = ""


@dataclass(frozen=True)
class Slider:
    """A number in a range."""

    label: str
    minimum: float
    maximum: float
    step: float
    get: Callable[[], float]
    set: Callable[[float], None]
    unit: str = ""
    description: str = ""


@dataclass(frozen=True)
class Text:
    """A line of text; ``set`` validates it."""

    label: str
    get: Callable[[], str]
    set: Callable[[str], None]
    placeholder: str = ""
    description: str = ""


@dataclass(frozen=True)
class Items:
    """An editable list of strings (folders, pinned apps …): add, remove, reorder."""

    label: str
    get: Callable[[], Sequence[str]]
    set: Callable[[Sequence[str]], None]
    describe: Callable[[str], str] = str
    add_label: str = "Add…"
    add: Callable[[], str | None] | None = None  # asks for a new item (None: cancelled)
    reorderable: bool = False
    description: str = ""


@dataclass(frozen=True)
class Action:
    """A button that does something now."""

    label: str
    run: Callable[[], str | None]  # returns a message to show, if any
    description: str = ""
    destructive: bool = False


@dataclass(frozen=True)
class Info:
    """A read-only value."""

    label: str
    get: Callable[[], str]


type Control = Toggle | Choice | Slider | Text | Items | Action | Info


@dataclass(frozen=True)
class Section:
    """A titled group of controls."""

    title: str
    controls: Sequence[Control]


@dataclass
class PageSpec:
    """A Settings page: Basic sections shown first, Advanced sections in an expandable area."""

    id: str
    title: str
    icon: str
    basic: Callable[[], Sequence[Section]]
    advanced: Callable[[], Sequence[Section]] = field(default=list)
