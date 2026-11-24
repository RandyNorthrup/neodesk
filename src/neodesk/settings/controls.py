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
    shown: Callable[[], bool] | None = None  # None: always; else read on every refresh, and the row hidden when False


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
class RowAction:
    """A button on a row; with ``text_hint`` the row first shows a field and passes its text to ``run``."""

    label: str
    run: Callable[[str], str | None]
    text_hint: str | None = None
    secret: bool = False
    destructive: bool = False


def ignoring_text[**P](action: Callable[P, str], *args: P.args, **kwargs: P.kwargs) -> Callable[[str], str]:
    """A row action that does not use the row's text field."""
    return lambda _text: action(*args, **kwargs)


@dataclass(frozen=True)
class Row:
    """One line of a dynamic list (a network, a device): what it is and what can be done with it."""

    title: str
    detail: str
    actions: Sequence[RowAction] = ()
    icon: str = ""  # a symbolic icon name, at text size
    app_icon: str = ""  # an app's own icon (a Gio icon string: a name or an image file), at app size


@dataclass(frozen=True)
class Rows:
    """A list that changes on its own (networks in range, nearby devices); re-read on every refresh."""

    label: str
    rows: Callable[[], Sequence[Row]]
    empty: str = "Nothing here"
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


@dataclass(frozen=True)
class Meter:
    """A live level (0 to 1), read only while the page is on screen; ``start``/``stop`` run on show and hide."""

    label: str
    level: Callable[[], float]
    start: Callable[[], None]
    stop: Callable[[], None]
    description: str = ""


@dataclass(frozen=True)
class Group:
    """Controls that come and go with the system (one volume slider per playing app); re-read on every refresh."""

    label: str
    controls: Callable[[], Sequence[Control]]
    empty: str = "Nothing here"
    description: str = ""


@dataclass(frozen=True)
class Screen:
    """One screen in an Arrangement, in logical pixels."""

    name: str
    x: int
    y: int
    width: int
    height: int


@dataclass(frozen=True)
class Arrangement:
    """Screens to drag into place; ``move`` gets the new top-left corner of the screen that was dropped."""

    label: str
    screens: Callable[[], Sequence[Screen]]
    move: Callable[[str, int, int], None]
    description: str = ""


type Control = Toggle | Choice | Slider | Text | Items | Rows | Action | Info | Meter | Group | Arrangement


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
