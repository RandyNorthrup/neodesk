"""What the power menu shows and does, as the owner's ``~/.local/bin/power-menu`` did with fuzzel 1.15.

The script piped six lines into ``fuzzel --dmenu`` and ran a command for the line fuzzel printed::

    *Lock)        loginctl lock-session
    *Sleep)       systemctl suspend
    *Restart)     systemctl reboot
    *"Shut down") systemctl poweroff
    *"Log out")   hyprctl dispatch 'hl.dsp.exit()'

Cancel (or anything else) did nothing. The lines begin with two spaces where the script's Nerd Font icons were
meant to be; the script holds none, so fuzzel drew the spaces.

The search is fuzzel's default "fzf" match: each word of the search (lowercased, split on spaces) must appear in
order in the lowercased title, each as the longest run of characters found from where the previous one ended. The
matches are sorted by their longest run, then whether the first run starts a word, then fewer runs, then an earlier
start, then a shorter title, keeping the previous order for ties. Typing a character searches the current matches
and selects the first; deleting searches every line again and keeps the selection where it was when it can.

Keys are fuzzel's default bindings (paste is the one not recreated). Enter prints (here: chooses) the selected line,
or the search text when nothing matches; Shift+Enter chooses the search text as typed, which the script then matched
like any other line, so typing "Lock" and Shift+Enter locked too.
"""

from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from enum import Enum, StrEnum, auto

PROMPT = "Power  "
LINES = 6  # --lines 6: one page shows six matches
ENTRIES = ("  Lock", "  Sleep", "  Restart", "  Shut down", "  Log out", "  Cancel")
SIZE_MAX = 2**64 - 1  # fuzzel's selection is a size_t: with no matches it can wrap to this and come back at the end


class Action(Enum):
    """What choosing a line does."""

    LOCK = auto()
    SLEEP = auto()
    RESTART = auto()
    SHUT_DOWN = auto()
    LOG_OUT = auto()


CHOICES = (
    ("Lock", Action.LOCK),
    ("Sleep", Action.SLEEP),
    ("Restart", Action.RESTART),
    ("Shut down", Action.SHUT_DOWN),
    ("Log out", Action.LOG_OUT),
)


def action_for(choice: str) -> Action | None:
    """The script's ``case "$choice"``: the first pattern the choice ends with, None for Cancel or anything else."""
    return next((action for suffix, action in CHOICES if choice.endswith(suffix)), None)


@dataclass(frozen=True)
class Entry:
    """One line of the menu."""

    index: int
    title: str

    @property
    def lowercase(self) -> str:
        """The title as fuzzel matches it."""
        return lower(self.title)


@dataclass(frozen=True)
class Match:
    """An entry the search matched, with the runs of its title that matched as (start, length)."""

    entry: Entry
    spans: tuple[tuple[int, int], ...] = ()

    @property
    def score(self) -> int:
        """The longest matched run."""
        return max((length for _, length in self.spans), default=0)

    @property
    def at_word(self) -> bool:
        """Whether the first run starts a word (at the start or after a space)."""
        if not self.spans:
            return False
        start = self.spans[0][0]
        return start == 0 or self.entry.lowercase[start - 1].isspace()


def lower(text: str) -> str:
    """Fuzzel's per-character lowercasing (a character whose lowercase is longer stays as it is)."""
    return "".join(low if len(low := c.lower()) == 1 else c for c in text)


def tokens(search: str) -> list[str]:
    """The search's words: lowercased, split on spaces, empty ones dropped."""
    return [word for word in lower(search).split(" ") if word]


def fzf_spans(haystack: str, needle: str, start: int) -> list[tuple[int, int]] | None:
    """Fuzzel's ``match_fzf`` of one word from ``start``: its runs, or None when it does not match."""
    spans: list[tuple[int, int]] = []
    rest = needle
    while rest:
        if start >= len(haystack):
            return None
        longest, longest_at = 0, 0
        for at in range(start, len(haystack)):
            length = 0
            while length < len(rest) and at + length < len(haystack) and rest[length] == haystack[at + length]:
                length += 1
            if length > longest:
                longest, longest_at = length, at
            if length == len(rest):
                break
        if longest == 0:
            return None
        spans.append((longest_at, longest))
        rest = rest[longest:]
        start = longest_at + longest
    return spans


def match(entry: Entry, words: Sequence[str]) -> Match | None:
    """``match_app`` for a dmenu line: every word must match (each from the title's start), runs accumulate."""
    if not words:
        return None
    spans: list[tuple[int, int]] = []
    for word in words:
        found = fzf_spans(entry.lowercase, word, 0)
        if found is None:
            return None
        spans.extend(found)
    return Match(entry, tuple(spans))


def sort_key(found: Match) -> tuple[int, bool, int, int, int]:
    """Fuzzel's ``match_compar`` for matches with runs (Python's sort keeps ties in order, as glibc's does)."""
    return (-found.score, not found.at_word, len(found.spans), found.spans[0][0], len(found.entry.title))


def search(entries: Sequence[Entry], text: str) -> list[Match]:
    """The matches for ``text`` among ``entries`` (in that order before sorting); every entry for no text."""
    if not text:
        return [Match(entry) for entry in entries]
    words = tokens(text)
    found = [m for entry in entries if (m := match(entry, words)) is not None]
    return sorted(found, key=sort_key)


class Outcome(StrEnum):
    """How a key or click left the menu."""

    OPEN = "open"  # still showing
    CANCELLED = "cancelled"
    CHOSEN = "chosen"


@dataclass
class Menu:
    """The prompt, the matches and the selection: fuzzel's ``prompt`` and ``matches`` for the power menu."""

    entries: tuple[Entry, ...] = tuple(Entry(i, title) for i, title in enumerate(ENTRIES))
    prompt: str = PROMPT
    text: str = ""
    cursor: int = 0
    selected: int = 0
    matches: list[Match] = field(default_factory=list)
    choice: str | None = None  # what fuzzel would have printed

    def __post_init__(self) -> None:
        """Show every entry."""
        self.matches = search(self.entries, self.text)

    # --- searching -----------------------------------------------------------------------------------------------

    def _update(self, *, incremental: bool) -> None:
        source = [m.entry for m in self.matches] if incremental else list(self.entries)
        self.matches = search(source, self.text)
        if self.selected >= len(self.matches) and self.selected > 0:
            self.selected = (len(self.matches) - 1) % (SIZE_MAX + 1)

    def type(self, chars: str) -> None:
        """Insert typed characters at the cursor; the first match is selected."""
        if not chars:
            return
        self.text = self.text[: self.cursor] + chars + self.text[self.cursor :]
        self.cursor += len(chars)
        self._update(incremental=True)
        if self.matches:
            self.selected = 0

    def _edit(self, text: str, cursor: int) -> bool:
        if (text, cursor) == (self.text, self.cursor):
            return False
        self.text, self.cursor = text, cursor
        self._update(incremental=False)
        return True

    # --- the page ------------------------------------------------------------------------------------------------

    def page(self, lines: int) -> tuple[list[Match], int]:
        """The matches on the selection's page and the selection's row on it."""
        number = self.selected // lines
        return self.matches[number * lines : (number + 1) * lines], self.selected % lines

    @property
    def current(self) -> Match | None:
        """The selected match (None when nothing matches)."""
        return self.matches[self.selected] if self.matches else None

    # --- moving the selection ------------------------------------------------------------------------------------

    def previous(self, *, wrap: bool = False) -> None:
        """Select the match above (from the first to the last with ``wrap``)."""
        if self.selected > 0:
            self.selected -= 1
        elif wrap and len(self.matches) > 1:
            self.selected = len(self.matches) - 1

    def next(self, *, wrap: bool = False) -> None:
        """Select the match below (from the last to the first with ``wrap``)."""
        if self.selected + 1 < len(self.matches):
            self.selected += 1
        elif wrap and len(self.matches) > 1:
            self.selected = 0

    def previous_page(self, lines: int) -> None:
        """A page up, or to the first match on the first page."""
        if self.selected // lines > 0:
            self.selected -= lines
        elif self.selected > 0:
            self.selected = 0

    def next_page(self, lines: int) -> None:
        """A page down, or to the last match on the last page."""
        pages = (len(self.matches) + lines - 1) // lines
        if self.selected // lines + 1 < pages:
            self.selected = min(self.selected + lines, len(self.matches) - 1)
        elif self.selected < len(self.matches) - 1:
            self.selected = len(self.matches) - 1

    def first(self) -> None:
        """Select the first match."""
        if self.matches:
            self.selected = 0

    def last(self) -> None:
        """Select the last match."""
        if self.matches:
            self.selected = len(self.matches) - 1

    def select_row(self, row: int, lines: int) -> None:
        """Select row ``row`` of the current page (the pointer moved onto it)."""
        self.selected = (self.selected // lines) * lines + row

    # --- choosing ------------------------------------------------------------------------------------------------

    def execute(self, *, as_typed: bool = False) -> Outcome:
        """Choose the selected line, or the search text when nothing matches or ``as_typed``."""
        chosen = None if as_typed else self.current
        self.choice = chosen.entry.title if chosen is not None else self.text
        return Outcome.CHOSEN

    def enter(self) -> Outcome:
        """Enter: nothing with an empty search and no matches, otherwise choose."""
        if not self.text and not self.matches:
            return Outcome.OPEN
        return self.execute()

    def tab(self) -> Outcome:
        """Tab: choose the only match, otherwise select the next (wrapping)."""
        if len(self.matches) == 1:
            return self.execute()
        self.next(wrap=True)
        return Outcome.OPEN

    def expunge(self) -> None:
        """Shift+Delete: fuzzel forgets how often the selection was chosen (dmenu counts none) and searches again."""
        self._update(incremental=False)

    def insert_selected(self) -> None:
        """Ctrl+Tab: put the selected line in the search."""
        chosen = self.current
        if chosen is None:
            return
        self.text, self.cursor = chosen.entry.title, len(chosen.entry.title)
        self._update(incremental=False)

    # --- editing the search --------------------------------------------------------------------------------------

    def _char(self, at: int) -> str:
        return self.text[at] if at < len(self.text) else "\0"  # fuzzel's text ends in a NUL

    def _previous_word(self) -> int:
        at = max(self.cursor - 1, 0)
        while at >= 0 and self._char(at).isspace():
            at -= 1
        while at >= 0 and not self._char(at).isspace():
            at -= 1
        return at + 1

    def _next_word(self) -> int:
        at = self.cursor
        while at < len(self.text) and not self.text[at].isspace():
            at += 1
        while at < len(self.text) and self.text[at].isspace():
            at += 1
        return at

    def move(self, where: Edit) -> None:
        """Move the cursor without changing the search."""
        targets = {
            Edit.HOME: 0,
            Edit.END: len(self.text),
            Edit.LEFT: max(self.cursor - 1, 0),
            Edit.RIGHT: min(self.cursor + 1, len(self.text)),
            Edit.WORD_LEFT: self._previous_word(),
            Edit.WORD_RIGHT: self._next_word(),
        }
        self.cursor = targets[where]

    def delete(self, what: Edit) -> None:
        """Delete part of the search and search every line again."""
        text, cursor = self.text, self.cursor
        match what:
            case Edit.LINE:
                self.text, self.cursor = "", 0
                self._update(incremental=False)
            case Edit.LEFT if cursor > 0:
                self._edit(text[: cursor - 1] + text[cursor:], cursor - 1)
            case Edit.RIGHT if cursor < len(text):
                self._edit(text[:cursor] + text[cursor + 1 :], cursor)
            case Edit.WORD_LEFT:
                start = self._previous_word()
                self._edit(text[:start] + text[cursor:], start)
            case Edit.WORD_RIGHT:
                end = self._next_word()
                self._edit(text[:cursor] + text[end:], cursor)
            case Edit.HOME if cursor > 0:
                self._edit(text[cursor:], 0)
            case Edit.END:
                self.text = text[:cursor]
                self._update(incremental=False)
            case _:
                pass


class Edit(Enum):
    """Where a cursor movement or deletion goes."""

    HOME = auto()
    END = auto()
    LEFT = auto()
    RIGHT = auto()
    WORD_LEFT = auto()
    WORD_RIGHT = auto()
    LINE = auto()


class Key(StrEnum):
    """A modifier fuzzel's bindings use."""

    CTRL = "ctrl"
    ALT = "alt"
    SHIFT = "shift"


CUSTOM_KEYS = (
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "0",
    "exclam",
    "at",
    "numbersign",
    "dollar",
    "percent",
    "dead_circumflex",
    "ampersand",
    "asterisk",
    "parenleft",
)

type Binding = Callable[[Menu], Outcome | None]


def _bindings() -> dict[tuple[str, frozenset[Key]], Binding]:
    none, ctrl, alt = frozenset[Key](), frozenset({Key.CTRL}), frozenset({Key.ALT})
    shift, ctrl_shift = frozenset({Key.SHIFT}), frozenset({Key.CTRL, Key.SHIFT})
    lines = LINES

    def cancel(_menu: Menu) -> Outcome:
        return Outcome.CANCELLED

    table: dict[tuple[str, frozenset[Key]], Binding] = {
        ("Escape", none): cancel,
        ("g", ctrl): cancel,
        ("c", ctrl): cancel,
        ("bracketleft", ctrl): cancel,
        ("Home", none): lambda m: m.move(Edit.HOME),
        ("a", ctrl): lambda m: m.move(Edit.HOME),
        ("End", none): lambda m: m.move(Edit.END),
        ("e", ctrl): lambda m: m.move(Edit.END),
        ("Left", none): lambda m: m.move(Edit.LEFT),
        ("b", ctrl): lambda m: m.move(Edit.LEFT),
        ("b", alt): lambda m: m.move(Edit.WORD_LEFT),
        ("Left", ctrl): lambda m: m.move(Edit.WORD_LEFT),
        ("Right", none): lambda m: m.move(Edit.RIGHT),
        ("f", ctrl): lambda m: m.move(Edit.RIGHT),
        ("f", alt): lambda m: m.move(Edit.WORD_RIGHT),
        ("Right", ctrl): lambda m: m.move(Edit.WORD_RIGHT),
        ("BackSpace", ctrl_shift): lambda m: m.delete(Edit.LINE),
        ("BackSpace", none): lambda m: m.delete(Edit.LEFT),
        ("h", ctrl): lambda m: m.delete(Edit.LEFT),
        ("BackSpace", ctrl): lambda m: m.delete(Edit.WORD_LEFT),
        ("w", ctrl): lambda m: m.delete(Edit.WORD_LEFT),
        ("BackSpace", alt): lambda m: m.delete(Edit.WORD_LEFT),
        ("Delete", none): lambda m: m.delete(Edit.RIGHT),
        ("KP_Delete", none): lambda m: m.delete(Edit.RIGHT),
        ("d", ctrl): lambda m: m.delete(Edit.RIGHT),
        ("d", alt): lambda m: m.delete(Edit.WORD_RIGHT),
        ("Delete", ctrl): lambda m: m.delete(Edit.WORD_RIGHT),
        ("KP_Delete", ctrl): lambda m: m.delete(Edit.WORD_RIGHT),
        ("u", ctrl): lambda m: m.delete(Edit.HOME),
        ("k", ctrl): lambda m: m.delete(Edit.END),
        ("Tab", ctrl): lambda m: m.insert_selected(),
        ("Delete", shift): lambda m: m.expunge(),
        ("KP_Delete", shift): lambda m: m.expunge(),
        ("Return", none): lambda m: m.enter(),
        ("KP_Enter", none): lambda m: m.enter(),
        ("y", ctrl): lambda m: m.enter(),
        ("Tab", none): lambda m: m.tab(),
        ("Return", shift): lambda m: m.execute(as_typed=True),
        ("KP_Enter", shift): lambda m: m.execute(as_typed=True),
        ("Up", none): lambda m: m.previous(),
        ("p", ctrl): lambda m: m.previous(),
        ("ISO_Left_Tab", none): lambda m: m.previous(wrap=True),
        ("Page_Up", none): lambda m: m.previous_page(lines),
        ("KP_Page_Up", none): lambda m: m.previous_page(lines),
        ("Down", none): lambda m: m.next(),
        ("n", ctrl): lambda m: m.next(),
        ("Page_Down", none): lambda m: m.next_page(lines),
        ("KP_Page_Down", none): lambda m: m.next_page(lines),
        ("Home", ctrl): lambda m: m.first(),
        ("End", ctrl): lambda m: m.last(),
    }
    for key in CUSTOM_KEYS:  # Alt+1 … Alt+( : fuzzel prints the selection with another exit code; the script ran it
        table[key, alt] = lambda m: m.execute()
    return table


BINDINGS = _bindings()


def press(menu: Menu, key: str, modifiers: frozenset[Key], text: str) -> Outcome:
    """A key press: its binding if it has one, otherwise the character it types (if any)."""
    binding = BINDINGS.get((key, modifiers))
    if binding is not None:
        return binding(menu) or Outcome.OPEN
    if text and text.isprintable() and not modifiers & {Key.CTRL, Key.ALT}:
        menu.type(text)
    return Outcome.OPEN
