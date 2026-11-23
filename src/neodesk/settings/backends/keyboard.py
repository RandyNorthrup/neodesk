"""Keyboard and touchpad through Hyprland's input options, and the keyboard shortcut editor.

Values NeoDesk sets live in the Hyprland settings store (applied at once, saved for later sessions); other
values are read from the running Hyprland. Shortcuts the user wrote in hyprland.lua are never edited there:
changing or removing one takes its key combination away (``hl.unbind``) in NeoDesk's file, which loads last, and
Reset gives it back.
"""

import json
import re
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from neodesk.compositor.hyprland_settings import Bind, Gesture, HyprSettings, LuaValue
from neodesk.settings.controls import SettingError

EVDEV_LST = Path("/usr/share/X11/xkb/rules/evdev.lst")
CAPS = {
    "": "Caps Lock",
    "caps:escape": "Escape",
    "ctrl:nocaps": "Control",
    "caps:backspace": "Backspace",
    "caps:none": "Nothing",
}
COMPOSE = {"": "None", "compose:ralt": "Right Alt", "compose:rctrl": "Right Ctrl", "compose:menu": "Menu"}
SWITCH = {
    "": "None",
    "grp:win_space_toggle": "Super+Space",
    "grp:alt_shift_toggle": "Alt+Shift",
    "grp:ctrl_space_toggle": "Ctrl+Space",
    "grp:caps_toggle": "Caps Lock",
}
GROUPS = {"caps": CAPS, "compose": COMPOSE, "switch": SWITCH}
ACCEL = {"adaptive": "Adaptive", "flat": "Flat (none)"}
# The numeric input options Settings changes, with the range it accepts (Hyprland itself checks none of them).
NUMBERS: dict[tuple[str, ...], tuple[float, float]] = {
    ("input", "repeat_delay"): (100, 1000),  # ms before a held key repeats
    ("input", "repeat_rate"): (10, 80),  # repeats per second
    ("input", "sensitivity"): (-1, 1),  # pointer speed; libinput's range
}
WORKSPACE_SWIPE = Gesture(3, "horizontal", "workspace")
MAX_LAYOUTS = 4
_KEYS = re.compile(r"((SUPER|SHIFT|CTRL|CONTROL|ALT|MOD[1-5])\s*\+\s*)*[A-Za-z0-9_]{1,24}", re.IGNORECASE)
_BIND = re.compile(r'^\s*hl\.bind\(\s*"([^"]+)"\s*,\s*(.+?)\)\s*(?:--.*)?$')
_EXEC = re.compile(r'hl\.dsp\.exec_cmd\(\s*"((?:[^"\\]|\\.)*)"\s*\)')
_DISPATCHER = re.compile(r"hl\.dsp\.(\w+)")

type ReadOption = Callable[[str], LuaValue | None]


class Store(Protocol):
    """What the keyboard backend needs from the Hyprland settings store."""

    settings: HyprSettings

    def option(self, path: Sequence[str]) -> LuaValue | None:
        """A value NeoDesk set (None: not set by NeoDesk)."""

    def set_option(self, path: Sequence[str], value: LuaValue) -> None:
        """Set and apply a value."""

    def set_shortcuts(self, shortcuts: Sequence[Bind], unbinds: Sequence[str]) -> None:
        """Replace the editor's bindings and taken-away keys."""

    def set_gestures(self, gestures: Sequence[Gesture]) -> None:
        """Replace NeoDesk's gestures."""


def layouts(lst: Path = EVDEV_LST) -> list[tuple[str, str]]:
    """(code, name) of every keyboard layout XKB knows."""
    try:
        lines = lst.read_text(encoding="utf-8").splitlines()
    except OSError:
        return [("us", "English (US)")]
    found, inside = [], False
    for line in lines:
        if line.startswith("! "):
            inside = line.strip() == "! layout"
        elif inside and line.strip():
            code, _, name = line.strip().partition(" ")
            found.append((code, name.strip()))
    return found


@dataclass(frozen=True)
class Shortcut:
    """A key binding: who made it, the keys, and what it does."""

    keys: str
    action: str  # a command line, or the name of a Hyprland action ("focus", "close"…)
    command: str | None  # set for bindings that run a command (those can be changed)
    yours: bool  # written in hyprland.lua (False: made in NeoDesk)


def user_shortcuts(text: str) -> list[Shortcut]:
    """Bindings written in hyprland.lua (one ``hl.bind`` per line)."""
    found = []
    for line in text.splitlines():
        match = _BIND.match(line)
        if match is None:
            continue
        keys, target = match.group(1), match.group(2)
        command = _EXEC.search(target)
        if command:
            decoded = _decoded(command.group(1))
            action = "Lua" if decoded is None else decoded
        else:
            dispatcher = _DISPATCHER.search(target)
            action, decoded = (dispatcher.group(1) if dispatcher else "Lua"), None
        found.append(Shortcut(_normal(keys), action, decoded, yours=True))
    return found


def _decoded(escaped: str) -> str | None:
    """A command's text with its escapes decoded; None when JSON does not know one (Lua's escaped quote or number).

    Such a binding is shown as Lua: it can be removed, not edited (reading it used to fail the whole list).
    """
    try:
        return str(json.loads(f'"{escaped}"'))
    except ValueError:
        return None


def _normal(keys: str) -> str:
    """Modifiers and single-letter keys in capitals (Hyprland matches letters either way).

    Key names such as Return keep their spelling, which XKB needs.
    """
    *mods, key = (part.strip() for part in keys.split("+"))
    return " + ".join([*(m.upper() for m in mods), key.upper() if len(key) == 1 else key])


def check_keys(keys: str) -> str:
    """A key combination like ``SUPER + SHIFT + T``."""
    if not _KEYS.fullmatch(keys.strip()):
        msg = f"{keys!r} is not a key combination like SUPER + T"
        raise SettingError(msg)
    return _normal(keys)


class Keyboard:
    """Input options, layouts, gestures and shortcuts for Settings."""

    def __init__(self, store: Store, read_option: ReadOption, hyprland_lua: Path, lst: Path = EVDEV_LST) -> None:
        """``read_option`` asks the running Hyprland (``input:kb_layout``); ``hyprland_lua`` is the user's file."""
        self.store, self.read_option, self.hyprland_lua, self.lst = store, read_option, hyprland_lua, lst

    def get(self, *path: str) -> LuaValue | None:
        """An input option: NeoDesk's value, else the running Hyprland's."""
        mine = self.store.option(path)
        return mine if mine is not None else self.read_option(":".join(path))

    def set(self, *path: str, value: LuaValue) -> None:
        """Change an input option now and for later sessions."""
        self.store.set_option(path, value)

    def set_number(self, *path: str, value: float) -> None:
        """Change a numeric input option (one of NUMBERS) within its range."""
        low, high = NUMBERS[path]
        if not low <= value <= high:
            msg = f"{path[-1].replace('_', ' ')} is {low:g} to {high:g}, not {value:g}"
            raise SettingError(msg)
        self.set(*path, value=value)

    def set_accel_profile(self, profile: str) -> None:
        """Pointer acceleration: one of ACCEL."""
        if profile not in ACCEL:
            msg = f"{profile!r} is not a pointer acceleration profile"
            raise SettingError(msg)
        self.set("input", "accel_profile", value=profile)

    # Layouts and XKB options ----------------------------------------------------------------------------------

    def current_layouts(self) -> list[str]:
        """Layout codes in order (the first is used at start)."""
        value = self.get("input", "kb_layout")
        return [code for code in str(value or "us").split(",") if code]

    def set_layouts(self, codes: Sequence[str]) -> None:
        """Use these layouts, the first by default."""
        known = {code for code, _ in layouts(self.lst)}
        unknown = [code for code in codes if code not in known]
        if unknown or not codes or len(codes) > MAX_LAYOUTS:
            msg = f"choose 1 to {MAX_LAYOUTS} known layouts" + (f" ({', '.join(unknown)} unknown)" if unknown else "")
            raise SettingError(msg)
        self.set("input", "kb_layout", value=",".join(codes))

    def xkb_options(self) -> list[str]:
        """The XKB options in use."""
        return [o for o in str(self.get("input", "kb_options") or "").split(",") if o]

    def group(self, name: str) -> str:
        """The option chosen in one group (caps, compose, switch), "" for none."""
        return next((o for o in self.xkb_options() if o in GROUPS[name]), "")

    def set_group(self, name: str, option: str) -> None:
        """Choose one option of a group, keeping every other XKB option."""
        if option not in GROUPS[name]:
            msg = f"{option!r} is not a choice here"
            raise SettingError(msg)
        kept = [o for o in self.xkb_options() if o not in GROUPS[name]]
        self.set("input", "kb_options", value=",".join([*kept, *([option] if option else [])]))

    # Gestures -------------------------------------------------------------------------------------------------

    def workspace_swipe(self) -> bool:
        """Whether three fingers sideways switch workspaces (NeoDesk's gesture)."""
        return WORKSPACE_SWIPE in self.store.settings.gestures

    def set_workspace_swipe(self, on: bool) -> None:  # noqa: FBT001 - a switch
        """Turn the workspace swipe on or off."""
        others = [g for g in self.store.settings.gestures if g != WORKSPACE_SWIPE]
        self.store.set_gestures([*others, *([WORKSPACE_SWIPE] if on else [])])

    # Shortcuts ------------------------------------------------------------------------------------------------

    def _yours(self) -> list[Shortcut]:
        try:
            return user_shortcuts(self.hyprland_lua.read_text(encoding="utf-8"))
        except OSError:
            return []

    def _mine(self) -> tuple[list[Bind], list[str]]:
        settings = self.store.settings
        return list(settings.shortcuts), list(settings.unbinds)

    def shortcuts(self) -> list[Shortcut]:
        """Every binding in effect: yours (unless taken away) and NeoDesk's, by keys."""
        binds, unbinds = self._mine()
        yours = [s for s in self._yours() if s.keys not in unbinds]
        made = [Shortcut(b.keys, b.command, b.command, yours=False) for b in binds]
        return sorted([*yours, *made], key=lambda s: s.keys)

    def changed(self) -> list[str]:
        """Your bindings NeoDesk has taken away or replaced (Reset gives them back)."""
        return [s.keys for s in self._yours() if s.keys in self._mine()[1]]

    def set_shortcut(self, keys: str, command: str, replacing: str | None = None) -> None:
        """Bind ``keys`` to run ``command`` (``replacing``: the binding being edited, whose keys may change)."""
        keys = check_keys(keys)
        if not command.strip() or "\n" in command:
            msg = "the command is one line"
            raise SettingError(msg)
        binds, unbinds = self._mine()
        yours = {s.keys for s in self._yours()}
        old = check_keys(replacing) if replacing else None
        binds = [b for b in binds if b.keys not in {keys, old}]
        unbinds += [k for k in (keys, old) if k in yours]
        self.store.set_shortcuts([*binds, Bind(keys, command.strip())], unbinds)

    def remove_shortcut(self, keys: str) -> str:
        """Stop a binding (yours is taken away; NeoDesk's is deleted)."""
        binds, unbinds = self._mine()
        yours = {s.keys for s in self._yours()}
        self.store.set_shortcuts([b for b in binds if b.keys != keys], unbinds + ([keys] if keys in yours else []))
        return f"{keys} removed"

    def reset_shortcut(self, keys: str) -> str:
        """Give back your own binding for ``keys``."""
        binds, unbinds = self._mine()
        self.store.set_shortcuts([b for b in binds if b.keys != keys], [k for k in unbinds if k != keys])
        return f"{keys} is back as you wrote it"
