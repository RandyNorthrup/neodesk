"""Settings, Keyboard & touchpad page: layout, key repeat, touchpad, pointer; XKB options and shortcuts.

Advanced: several layouts and the switch key, Caps Lock and Compose, keyboard backlight, touchpad behaviour,
gestures and the keyboard shortcut editor.
"""

from collections.abc import Callable, Sequence

from neodesk.settings import controls as c
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends.backlight import Backlight

ADD_HINT = "SUPER + B = firefox"


def parse_new(text: str) -> tuple[str, str]:
    """``keys = command`` as typed in the Add row."""
    keys, sep, command = text.partition("=")
    if not sep:
        msg = f"type the keys, '=', then the command, e.g. {ADD_HINT}"
        raise c.SettingError(msg)
    return keys.strip(), command.strip()


class KeyboardPage:
    """The page's settings and their backends."""

    def __init__(self, keyboard: kb.Keyboard, light: Backlight) -> None:
        """``light`` is the keyboard backlight (absent on most desktops)."""
        self.kb, self.light = keyboard, light
        self._layout_names = dict(kb.layouts(keyboard.lst))

    def number(self, *path: str, default: float) -> float:
        """A numeric input option (``default`` when Hyprland reports none)."""
        value = self.kb.get(*path)
        return float(value) if isinstance(value, int | float) and not isinstance(value, bool) else default

    def option(self, label: str, *path: str, description: str = "") -> c.Toggle:
        """A switch for a boolean input option."""
        return c.Toggle(label, lambda: bool(self.kb.get(*path)), lambda v: self.kb.set(*path, value=v), description)

    def layout_options(self) -> list[tuple[str, str]]:
        """Every layout, by name."""
        return sorted(((code, name) for code, name in self._layout_names.items()), key=lambda item: item[1].lower())

    def set_first_layout(self, code: str) -> None:
        """Use ``code`` first (others stay after it)."""
        self.kb.set_layouts([code, *(o for o in self.kb.current_layouts() if o != code)])

    def add_layout(self, code: str) -> None:
        """Add a layout after the others."""
        if code and code not in self.kb.current_layouts():
            self.kb.set_layouts([*self.kb.current_layouts(), code])

    def set_layouts(self, codes: Sequence[str]) -> None:
        """Reorder or remove layouts."""
        self.kb.set_layouts(list(codes))

    def shortcut_rows(self) -> list[c.Row]:
        """Every binding with what can be done to it."""
        rows = []
        for shortcut in self.kb.shortcuts():
            actions = []
            if shortcut.command is not None:
                actions.append(c.RowAction("Command", self._edit_command(shortcut), text_hint=shortcut.command))
                actions.append(c.RowAction("Keys", self._edit_keys(shortcut), text_hint="New keys, e.g. SUPER + B"))
            actions.append(
                c.RowAction("Remove", c.ignoring_text(self.kb.remove_shortcut, shortcut.keys), destructive=True)
            )
            detail = shortcut.action if shortcut.yours else f"{shortcut.action} (made in NeoDesk)"
            rows.append(c.Row(shortcut.keys, detail, actions, "input-keyboard-symbolic"))
        rows.append(c.Row("New shortcut", "", [c.RowAction("Add", self.add_shortcut, text_hint=ADD_HINT)]))
        return rows

    def _edit_command(self, shortcut: kb.Shortcut) -> Callable[[str], str]:
        def run(command: str) -> str:
            self.kb.set_shortcut(shortcut.keys, command, replacing=shortcut.keys)
            return f"{shortcut.keys} now runs {command.strip()}"

        return run

    def _edit_keys(self, shortcut: kb.Shortcut) -> Callable[[str], str]:
        def run(keys: str) -> str:
            self.kb.set_shortcut(keys, shortcut.command or "", replacing=shortcut.keys)
            return f"{shortcut.action} moved to {kb.check_keys(keys)}"

        return run

    def add_shortcut(self, text: str) -> str:
        """Add ``keys = command``."""
        keys, command = parse_new(text)
        self.kb.set_shortcut(keys, command)
        return f"{kb.check_keys(keys)} runs {command}"

    def changed_rows(self) -> list[c.Row]:
        """Your bindings NeoDesk changed or removed, with Reset."""
        return [
            c.Row(keys, "Changed in NeoDesk", [c.RowAction("Reset", c.ignoring_text(self.kb.reset_shortcut, keys))])
            for keys in self.kb.changed()
        ]

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Keyboard",
                [
                    c.Choice(
                        "Layout", self.layout_options, lambda: self.kb.current_layouts()[0], self.set_first_layout
                    ),
                    c.Slider(
                        "Repeat delay",
                        *kb.NUMBERS["input", "repeat_delay"],
                        50,
                        lambda: self.number("input", "repeat_delay", default=600),
                        lambda v: self.kb.set_number("input", "repeat_delay", value=int(v)),
                        unit=" ms",
                        description="How long to hold a key before it repeats",
                    ),
                    c.Slider(
                        "Repeat rate",
                        *kb.NUMBERS["input", "repeat_rate"],
                        5,
                        lambda: self.number("input", "repeat_rate", default=25),
                        lambda v: self.kb.set_number("input", "repeat_rate", value=int(v)),
                        unit=" per second",
                    ),
                ],
            ),
            c.Section(
                "Touchpad and mouse",
                [
                    self.option(
                        "Natural scrolling",
                        "input",
                        "touchpad",
                        "natural_scroll",
                        description="Content moves with your fingers",
                    ),
                    self.option("Tap to click", "input", "touchpad", "tap_to_click"),
                    c.Slider(
                        "Pointer speed",
                        *kb.NUMBERS["input", "sensitivity"],
                        0.1,
                        lambda: self.number("input", "sensitivity", default=0),
                        lambda v: self.kb.set_number("input", "sensitivity", value=round(v, 1)),
                    ),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        light: list[c.Control] = (
            [
                c.Slider(
                    "Keyboard backlight",
                    0,
                    100,
                    5,
                    lambda: self.light.percent() or 0,
                    self.light.set_percent,
                    unit=" %",
                )
            ]
            if self.light.device() is not None
            else []
        )
        return [
            c.Section(
                "Layouts",
                [
                    c.Items(
                        "Layouts in use",
                        self.kb.current_layouts,
                        self.set_layouts,
                        describe=lambda code: self._layout_names.get(code, code),
                        reorderable=True,
                        description="The first is used when you log in",
                    ),
                    c.Choice("Add a layout", lambda: [("", "—"), *self.layout_options()], lambda: "", self.add_layout),
                    c.Choice(
                        "Switch layout with",
                        lambda: list(kb.SWITCH.items()),
                        lambda: self.kb.group("switch"),
                        lambda v: self.kb.set_group("switch", v),
                    ),
                    c.Choice(
                        "Caps Lock acts as",
                        lambda: list(kb.CAPS.items()),
                        lambda: self.kb.group("caps"),
                        lambda v: self.kb.set_group("caps", v),
                    ),
                    c.Choice(
                        "Compose key",
                        lambda: list(kb.COMPOSE.items()),
                        lambda: self.kb.group("compose"),
                        lambda v: self.kb.set_group("compose", v),
                        "Type accented letters: Compose, then ' and e",
                    ),
                    *light,
                ],
            ),
            c.Section(
                "Touchpad",
                [
                    self.option("Disable while typing", "input", "touchpad", "disable_while_typing"),
                    c.Toggle(
                        "Swipe three fingers to switch workspaces", self.kb.workspace_swipe, self.kb.set_workspace_swipe
                    ),
                    c.Choice(
                        "Pointer acceleration",
                        lambda: list(kb.ACCEL.items()),
                        lambda: str(self.kb.get("input", "accel_profile") or "adaptive"),
                        self.kb.set_accel_profile,
                    ),
                ],
            ),
            c.Section(
                "Keyboard shortcuts",
                [
                    c.Rows(
                        "Shortcuts",
                        self.shortcut_rows,
                        "No shortcuts",
                        "Shortcuts in hyprland.lua stay there: changing one overrides it, and Reset gives it back",
                    ),
                    c.Rows("Changed shortcuts", self.changed_rows, "None of your shortcuts are changed"),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("keyboard", "Keyboard & touchpad", "input-keyboard-symbolic", self.basic, self.advanced)
