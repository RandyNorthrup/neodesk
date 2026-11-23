"""A modal glass prompt for agents (network passwords, Bluetooth pairing codes).

It takes the keyboard exclusively and stays until answered: a request arriving on its own must not vanish on a
stray click. ``ask`` shows one question and calls back with the answer (None when cancelled); requests that arrive
while one is open wait their turn.
"""

from collections.abc import Callable
from dataclasses import dataclass, field

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.ui import a11y, glass, layer_shell  # noqa: E402

WIDTH_PX = 420


@dataclass(frozen=True)
class Field:
    """One text field of a prompt."""

    key: str
    label: str
    secret: bool = True
    value: str = ""


@dataclass(frozen=True)
class Answer:
    """What the user entered."""

    values: dict[str, str]
    remember: bool


@dataclass
class Question:
    """A prompt to show."""

    title: str
    message: str
    fields: list[Field] = field(default_factory=list)
    confirm_label: str = "OK"
    remember_label: str | None = None  # a "Save password" switch when set
    on_answer: Callable[[Answer | None], None] = lambda _a: None


class Prompt:
    """Shows Questions one after another."""

    def __init__(self) -> None:
        """Create the (hidden) prompt surface."""
        self.window = Gtk.Window(title="NeoDesk prompt")
        self.window.add_css_class("neodesk-surface")
        layer_shell.init(self.window, "neodesk-prompt", layer_shell.Layer.OVERLAY, layer_shell.Keyboard.EXCLUSIVE)
        layer_shell.anchor(self.window, set(layer_shell.Edge))
        layer_shell.cover_others(self.window)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key)
        self.window.add_controller(keys)
        self.queue: list[Question] = []
        self.current: Question | None = None
        self.entries: dict[str, Gtk.Entry | Gtk.PasswordEntry] = {}
        self.remember: Gtk.Switch | None = None

    def ask(self, question: Question) -> None:
        """Show ``question`` now, or after the ones before it."""
        self.queue.append(question)
        if self.current is None:
            self._next()

    def withdraw(self, question: Question) -> None:
        """Drop ``question`` without answering (the asker gave up)."""
        if question in self.queue:
            self.queue.remove(question)
        if question is self.current:
            self.current = None
            self.window.set_visible(False)
            self._next()

    def _next(self) -> None:
        if not self.queue:
            return
        self.current = question = self.queue.pop(0)
        sheet, body = glass.sheet(question.title)
        sheet.set_size_request(WIDTH_PX, -1)
        if question.message:
            body.append(Gtk.Label(label=question.message, xalign=0, wrap=True))
        self.entries = {}
        for item in question.fields:
            body.append(Gtk.Label(label=item.label, xalign=0))
            entry: Gtk.Entry | Gtk.PasswordEntry = (
                Gtk.PasswordEntry(show_peek_icon=True) if item.secret else Gtk.Entry()
            )
            entry.set_text(item.value)
            a11y.name(entry, item.label)
            entry.connect("activate", lambda *_: self._finish(confirmed=True))
            body.append(entry)
            self.entries[item.key] = entry
        self.remember = None
        if question.remember_label:
            row = Gtk.Box(spacing=8)
            row.append(Gtk.Label(label=question.remember_label, hexpand=True, xalign=0))
            self.remember = Gtk.Switch(active=True)
            a11y.name(self.remember, question.remember_label)
            row.append(self.remember)
            body.append(row)
        buttons = Gtk.Box(spacing=8, halign=Gtk.Align.END)
        cancel = Gtk.Button(label="Cancel")
        cancel.connect("clicked", lambda *_: self._finish(confirmed=False))
        confirm = Gtk.Button(label=question.confirm_label)
        confirm.connect("clicked", lambda *_: self._finish(confirmed=True))
        buttons.append(cancel)
        buttons.append(confirm)
        body.append(buttons)
        # The dimmed backdrop covers the whole output and the card is centred on it: the backdrop was only as large as
        # the card, a dark square that showed past its rounded corners on a light wallpaper.
        centre = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)  # fills the window
        centre.add_css_class("neodesk-scrim")
        sheet.set_halign(Gtk.Align.CENTER)
        sheet.set_valign(Gtk.Align.CENTER)
        sheet.set_vexpand(True)
        centre.append(sheet)
        self.window.set_child(centre)
        self.window.present()
        first: Gtk.Widget = next(iter(self.entries.values()), confirm)
        first.grab_focus()

    def _finish(self, *, confirmed: bool) -> None:
        question = self.current
        if question is None:
            return
        result = None
        if confirmed:
            values = {key: entry.get_text() for key, entry in self.entries.items()}
            result = Answer(values, self.remember.get_active() if self.remember is not None else False)
        self.current = None
        self.window.set_visible(False)
        question.on_answer(result)
        self._next()

    def _key(self, _c: Gtk.EventControllerKey, keyval: int, _code: int, _state: Gdk.ModifierType) -> bool:
        if keyval == Gdk.KEY_Escape:
            self._finish(confirmed=False)
            return True
        return False
