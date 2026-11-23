"""The power menu: fuzzel's search, keys and drawing, and the script's actions through logind and the compositor."""

import logging
from collections.abc import Sequence
from pathlib import Path
from typing import cast, override

import gi
import pytest

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.compositor import hyprland  # noqa: E402
from neodesk.compositor.base import Backend, CompositorError, Monitor, Window  # noqa: E402
from neodesk.power_menu import actions, model, render  # noqa: E402
from neodesk.power_menu.model import Action, Edit, Key, Menu, Outcome  # noqa: E402
from tests.images import load_png  # noqa: E402 - after gi.require_version, as the imports above

GOLDEN = Path(__file__).parents[1] / "golden" / "power_menu"
NO_KEYS: frozenset[Key] = frozenset()
CTRL, ALT, SHIFT = frozenset({Key.CTRL}), frozenset({Key.ALT}), frozenset({Key.SHIFT})


def titles(menu: Menu) -> list[str]:
    return [m.entry.title.strip() for m in menu.matches]


def selected_title(menu: Menu) -> str | None:
    return menu.current.entry.title if menu.current is not None else None


def typed(text: str, *keys: str) -> Menu:
    menu = Menu()
    for char in text:
        model.press(menu, char, NO_KEYS, char)
    for key in keys:
        model.press(menu, key, NO_KEYS, key if len(key) == 1 else "")  # a one-character key types itself
    return menu


# --- the script's choices ---------------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("choice", "action"),
    [
        ("  Lock", Action.LOCK),
        ("  Sleep", Action.SLEEP),
        ("  Restart", Action.RESTART),
        ("  Shut down", Action.SHUT_DOWN),
        ("  Log out", Action.LOG_OUT),
        ("  Cancel", None),
        ("Lock", Action.LOCK),  # Shift+Enter on typed text: the script matched it like a line
        ("lock", None),  # the case patterns are case-sensitive
        ("Lock it", None),
        ("", None),
    ],
)
def test_choices_map_to_the_scripts_actions(choice: str, action: Action | None) -> None:
    assert model.action_for(choice) is action


def test_the_menu_shows_the_scripts_lines() -> None:
    assert [m.entry.title for m in Menu().matches] == [
        "  Lock",
        "  Sleep",
        "  Restart",
        "  Shut down",
        "  Log out",
        "  Cancel",
    ]
    assert Menu().prompt == "Power  "


# --- fuzzel's fzf search ----------------------------------------------------------------------------------------------


def test_a_word_takes_its_longest_run_not_its_first_letter() -> None:
    assert model.fzf_spans("  restart", "rt", 0) == [(7, 2)]
    assert model.fzf_spans("  shut down", "sd", 0) == [(2, 1), (7, 1)]
    assert model.fzf_spans("  lock", "kl", 0) is None
    assert model.fzf_spans("ab", "abc", 0) is None


@pytest.mark.parametrize(
    ("search", "expected"),
    [
        ("s", ["Sleep", "Shut down", "Restart"]),  # word starts first, then the earlier start
        ("o", ["Lock", "Log out", "Shut down"]),  # equal runs and starts: the shorter title first
        ("lo", ["Lock", "Log out"]),
        ("LO", ["Lock", "Log out"]),  # lowercased
        ("rt", ["Restart"]),
        ("t", ["Restart", "Shut down", "Log out"]),
        ("sh do", ["Shut down"]),  # every word must match
        ("do sh", ["Shut down"]),  # each word is searched from the title's start
        ("x", []),
        (" ", []),  # only spaces: no words, nothing matches
        ("lo  ", ["Lock", "Log out"]),  # spaces around words are dropped
        (" lo", []),  # typing searches only the current matches, and " " matched none (as fuzzel shows it)
    ],
)
def test_search_order_follows_fuzzel(search: str, expected: list[str]) -> None:
    assert titles(typed(search)) == expected


def test_deleting_searches_every_line_again() -> None:
    assert titles(typed(" lo", "Home", "Delete")) == ["Lock", "Log out"]


def test_matched_runs_are_reported_for_highlighting() -> None:
    (lock, log_out) = typed("lo").matches
    assert lock.spans == ((2, 2),)
    assert log_out.spans == ((2, 2),)
    assert lock.at_word
    assert not model.Match(lock.entry, ((3, 1),)).at_word


# --- the selection ----------------------------------------------------------------------------------------------------


def test_arrows_move_the_selection_without_wrapping() -> None:
    menu = typed("", "Up")
    assert menu.selected == 0
    menu = typed("", *["Down"] * 8)
    assert menu.selected == 5
    assert menu.current is not None
    assert menu.current.entry.title == "  Cancel"


def test_tab_wraps_and_shift_tab_wraps_back() -> None:
    assert typed("", "ISO_Left_Tab").selected == 5
    assert typed("", *["Tab"] * 6).selected == 0


def test_tab_chooses_the_only_match() -> None:
    menu = typed("sh")
    assert model.press(menu, "Tab", NO_KEYS, "") is Outcome.CHOSEN
    assert menu.choice == "  Shut down"


def test_pages_and_first_and_last() -> None:
    assert typed("", "Page_Down").selected == 5
    menu = typed("", "Page_Down", "Page_Up")
    assert menu.selected == 0
    menu = Menu()
    model.press(menu, "End", CTRL, "")
    assert menu.selected == 5
    model.press(menu, "Home", CTRL, "")
    assert menu.selected == 0


def test_typing_selects_the_first_match() -> None:
    menu = typed("", "Down", "Down", "e")
    assert menu.selected == 0
    assert titles(menu) == ["Restart", "Sleep", "Cancel"]  # "e" is 4th in "  restart", 5th in "  sleep"


def test_deleting_keeps_the_selection_where_it_can() -> None:
    menu = typed("e", "Down", "Down", "BackSpace")
    assert titles(menu)[menu.selected] == "Restart"


def test_a_selection_past_an_empty_search_wraps_to_the_last_entry() -> None:
    """The selection is a size_t in fuzzel: Down x3, a search matching nothing, BackSpace selects Cancel."""
    menu = typed("", "Down", "Down", "Down", "x")
    assert selected_title(menu) is None
    model.press(menu, "BackSpace", NO_KEYS, "")
    assert selected_title(menu) == "  Cancel"


def test_the_page_holds_six_rows() -> None:
    page, row = typed("", "Down", "Down").page(model.LINES)
    assert [m.entry.title.strip() for m in page] == ["Lock", "Sleep", "Restart", "Shut down", "Log out", "Cancel"]
    assert row == 2


def test_select_row_picks_a_row_of_the_current_page() -> None:
    menu = Menu()
    menu.select_row(4, model.LINES)
    assert menu.selected == 4


# --- choosing and cancelling ------------------------------------------------------------------------------------------


@pytest.mark.parametrize(("key", "modifiers"), [("Escape", NO_KEYS), ("g", CTRL), ("c", CTRL), ("bracketleft", CTRL)])
def test_cancel_keys(key: str, modifiers: frozenset[Key]) -> None:
    menu = Menu()
    assert model.press(menu, key, modifiers, "") is Outcome.CANCELLED
    assert menu.choice is None


@pytest.mark.parametrize(("key", "modifiers"), [("Return", NO_KEYS), ("KP_Enter", NO_KEYS), ("y", CTRL), ("1", ALT)])
def test_enter_keys_choose_the_selection(key: str, modifiers: frozenset[Key]) -> None:
    menu = typed("", "Down")
    assert model.press(menu, key, modifiers, "") is Outcome.CHOSEN
    assert menu.choice == "  Sleep"


def test_enter_with_no_match_chooses_the_search_text() -> None:
    menu = typed("zz")
    assert model.press(menu, "Return", NO_KEYS, "") is Outcome.CHOSEN
    assert menu.choice == "zz"
    assert model.action_for(menu.choice) is None


def test_shift_enter_chooses_the_text_as_typed() -> None:
    menu = typed("Lock")
    assert model.press(menu, "Return", SHIFT, "") is Outcome.CHOSEN
    assert menu.choice == "Lock"
    assert model.action_for(menu.choice) is Action.LOCK


def test_insert_selected_puts_the_line_in_the_search() -> None:
    menu = typed("", "Down")
    model.press(menu, "Tab", CTRL, "")
    assert (menu.text, menu.cursor) == ("  Sleep", 7)
    assert titles(menu) == ["Sleep"]


# --- editing the search -----------------------------------------------------------------------------------------------


def test_cursor_movement() -> None:
    menu = typed("ab cd")
    model.press(menu, "Left", NO_KEYS, "")
    assert menu.cursor == 4
    model.press(menu, "Left", CTRL, "")
    assert menu.cursor == 3
    model.press(menu, "b", ALT, "")
    assert menu.cursor == 0
    model.press(menu, "Left", NO_KEYS, "")
    assert menu.cursor == 0
    model.press(menu, "Right", CTRL, "")
    assert menu.cursor == 3
    model.press(menu, "e", CTRL, "")
    assert menu.cursor == 5
    model.press(menu, "Right", NO_KEYS, "")
    assert menu.cursor == 5
    model.press(menu, "a", CTRL, "")
    assert menu.cursor == 0


@pytest.mark.parametrize(
    ("keys", "expected"),
    [
        ([("BackSpace", NO_KEYS)], ("ab c", 4)),
        ([("w", CTRL)], ("ab ", 3)),
        ([("BackSpace", CTRL)], ("ab ", 3)),
        ([("u", CTRL)], ("", 0)),
        ([("BackSpace", frozenset({Key.CTRL, Key.SHIFT}))], ("", 0)),
        ([("Home", NO_KEYS), ("Delete", NO_KEYS)], ("b cd", 0)),
        ([("Home", NO_KEYS), ("d", ALT)], ("cd", 0)),
        ([("Home", NO_KEYS), ("k", CTRL)], ("", 0)),
        ([("Left", NO_KEYS), ("Left", NO_KEYS), ("k", CTRL)], ("ab ", 3)),
        ([("Home", NO_KEYS), ("BackSpace", NO_KEYS)], ("ab cd", 0)),
    ],
)
def test_deleting(keys: list[tuple[str, frozenset[Key]]], expected: tuple[str, int]) -> None:
    menu = typed("ab cd")
    for key, modifiers in keys:
        model.press(menu, key, modifiers, "")
    assert (menu.text, menu.cursor) == expected


def test_typing_at_the_cursor_and_unbound_shortcuts_type_nothing() -> None:
    menu = typed("lk")
    model.press(menu, "Left", NO_KEYS, "")
    model.press(menu, "o", NO_KEYS, "o")
    model.press(menu, "c", NO_KEYS, "c")
    assert (menu.text, menu.cursor) == ("lock", 3)
    assert model.press(menu, "x", CTRL, "x") is Outcome.OPEN
    assert model.press(menu, "x", ALT, "x") is Outcome.OPEN
    assert menu.text == "lock"
    menu.move(Edit.END)
    menu.delete(Edit.LEFT)
    assert menu.text == "loc"


def test_expunge_searches_again_and_keeps_the_menu_open() -> None:
    menu = typed("o", "Down")
    assert model.press(menu, "Delete", SHIFT, "") is Outcome.OPEN
    assert titles(menu) == ["Lock", "Log out", "Shut down"]
    assert menu.selected == 1


# --- drawing ----------------------------------------------------------------------------------------------------------


def test_colours_are_premultiplied_as_fuzzel_does() -> None:
    color = render.Rgba(0x0D0809F2).pixman()
    # 13, 8, 9 and 242 scaled to 16 bits (x257), then multiplied by the alpha and divided by 65535, rounded down
    assert (color.red, color.green, color.blue, color.alpha) == (3170, 1951, 2195, 62194)
    white = render.Rgba(0xFFFFFFFF).pixman()
    assert (white.red, white.green, white.blue, white.alpha) == (65535, 65535, 65535, 65535)


def test_rounded_rectangle_region_keeps_fuzzels_rows() -> None:
    # radius 2 in a 10x6 box: corner rows 2-8 and 1-9 at the top, the last row 1-9, the middle full width; fuzzel's
    # bottom-row box for i = 0 is overwritten by the top row for i = radius
    assert render.rounded_rectangle_region(0, 0, 10, 6, 2) == [
        (2, 0, 8, 1),
        (1, 1, 9, 2),
        (0, 2, 10, 3),
        (1, 5, 9, 6),
        (0, 2, 10, 5),
    ]


def test_c_rounding_helpers() -> None:
    assert [render.roundf(v) for v in (0.5, 1.5, 2.4, -0.5, -1.5)] == [1, 2, 2, -1, -2]
    assert render.f32(0.1) != 0.1
    assert render.f32(0.5) == 0.5


def test_font_size_follows_dpi_aware_auto() -> None:
    laptop = render.Output(2, 2560, 1600, 300, 190)
    monitor = render.Output(1, 1920, 1080, 600, 340)
    unknown = render.Output(1, 1280, 800, 0, 0)
    assert render.font_size([laptop], 2.0) == (26.0, 96.0)
    assert render.font_size([monitor, laptop], 1.0) == (13.0, 96.0)  # any output above 1: sized by the scale
    assert render.font_size([unknown], 1.0) == (13.0, 96.0)  # no physical size: 96 dpi
    points, dpi = render.font_size([monitor], 1.0)
    assert points == 13.0
    assert dpi == pytest.approx(81.14, abs=0.01)  # 2203 px over a 27.15 inch (689.6 mm) diagonal
    assert render.font_size([], 1.5) == (19.5, 96.0)


@pytest.mark.parametrize(
    ("scale", "size", "logical", "row"),
    [(1.0, (282, 174), (282, 174), 22), (2.0, (546, 334), (273, 167), 42)],  # as fuzzel's window measured
)
def test_window_size_matches_fuzzel(scale: float, size: tuple[int, int], logical: tuple[int, int], row: int) -> None:
    renderer = render.Renderer(scale, render.font_size([], scale))
    assert (renderer.width, renderer.height) == size
    assert renderer.logical_size == logical
    assert renderer.row_height == row


def test_rows_under_the_pointer() -> None:
    renderer = render.Renderer(1.0, render.font_size([], 1.0))
    # rows start 2 + 8 + 22 px down; a row's background runs from 2 + 40 - 13 px to as far from the right edge
    assert renderer.row_at(29, 32, 6) == 0
    assert renderer.row_at(28, 32, 6) is None
    assert renderer.row_at(253, 32, 6) is None
    assert renderer.row_at(252, 163, 6) == 5
    assert renderer.row_at(100, 164, 6) is None
    assert renderer.row_at(100, 31, 6) is None
    assert renderer.row_at(100, 76, 2) is None


def _golden_window(name: str, size: tuple[int, int]) -> bytes:
    """The window's pixels in fuzzel's screenshot (found by its border; the rest of the output is black)."""
    shot = load_png(GOLDEN / f"{name}.png")
    assert shot is not None
    pixels, stride, channels = shot.get_pixels(), shot.get_rowstride(), shot.get_n_channels()
    lit = [
        (x, y)
        for y in range(shot.get_height())
        for x in range(shot.get_width())
        if any(pixels[y * stride + x * channels : y * stride + x * channels + 3])
    ]
    left, top = min(x for x, _ in lit), min(y for _, y in lit)
    width, height = size
    return b"".join(
        bytes(pixels[(top + y) * stride + (left + x) * channels + c] for x in range(width) for c in range(3))
        for y in range(height)
    )


@pytest.mark.parametrize(
    ("name", "scale", "text", "keys"),
    [
        ("1x", 1.0, "", ()),
        ("1x-lo", 1.0, "lo", ()),
        ("1x-long-search", 1.0, "restartrestartlock", ()),
        ("1x-cursor-home", 1.0, "do", ("Home",)),
        ("2x-down-down", 2.0, "", ("Down", "Down")),
    ],
)
def test_drawing_matches_fuzzels_screenshot(name: str, scale: float, text: str, keys: tuple[str, ...]) -> None:
    """The renderer's pixels, over black as the compositor shows them, equal fuzzel's (tests/golden/power_menu)."""
    renderer = render.Renderer(scale, render.font_size([], scale))
    image = renderer.render(typed(text, *keys))
    try:
        raw = image.pixels()
        width, height, stride = image.width, image.height, image.stride
    finally:
        image.close()
    # premultiplied BGRA over black is the premultiplied colour itself
    drawn = b"".join(bytes(raw[y * stride + x * 4 + c] for x in range(width) for c in (2, 1, 0)) for y in range(height))
    assert drawn == _golden_window(name, (width, height))


# --- actions ----------------------------------------------------------------------------------------------------------


class FakeCompositor(Backend):
    def __init__(self, error: str = "") -> None:
        self.exits, self.error = 0, error

    @override
    def monitors(self) -> list[Monitor]:
        return []

    @override
    def exit_session(self) -> None:
        if self.error:
            raise CompositorError(self.error)
        self.exits += 1

    @override
    def windows(self) -> list[Window]:
        return []

    @override
    def focus_window(self, window: Window) -> None:
        msg = f"the power menu focuses no window: {window.address}"
        raise AssertionError(msg)


class FakeBus:
    """Records logind calls and hands their completion callbacks back to the test."""

    def __init__(self) -> None:
        self.calls: list[tuple[str, str, str, str, object, int]] = []
        self.done: list[object] = []

    def call(self, *args: object) -> None:
        name, path, interface, method, parameters, _reply, flags, _timeout, _cancel, callback = args
        value = parameters.unpack() if isinstance(parameters, GLib.Variant) else None
        self.calls.append((str(name), str(path), str(interface), str(method), value, int(cast("int", flags))))
        self.done.append(callback)


class Answer:
    """A finished call: call_finish raises ``error`` when given."""

    def __init__(self, error: GLib.Error | None = None) -> None:
        self.error = error

    def call_finish(self, _result: object) -> None:
        if self.error is not None:
            raise self.error


INTERACTIVE_FLAG = int(Gio.DBusCallFlags.ALLOW_INTERACTIVE_AUTHORIZATION)


@pytest.mark.parametrize(
    ("action", "method", "arguments"),
    [
        (Action.LOCK, "LockSession", ("auto",)),
        (Action.SLEEP, "Suspend", (True,)),
        (Action.RESTART, "Reboot", (True,)),
        (Action.SHUT_DOWN, "PowerOff", (True,)),
    ],
)
def test_actions_call_logind_interactively(action: Action, method: str, arguments: Sequence[object]) -> None:
    bus, compositor = FakeBus(), FakeCompositor()
    actions.Session(compositor, lambda: cast("Gio.DBusConnection", bus)).run(action)
    assert bus.calls == [
        (
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            method,
            tuple(arguments),
            INTERACTIVE_FLAG,
        )
    ]
    assert compositor.exits == 0


def test_log_out_asks_the_compositor_and_not_logind() -> None:
    bus, compositor = FakeBus(), FakeCompositor()
    actions.Session(compositor, lambda: cast("Gio.DBusConnection", bus)).run(Action.LOG_OUT)
    assert compositor.exits == 1
    assert bus.calls == []


def test_failures_are_logged(caplog: pytest.LogCaptureFixture) -> None:
    bus = FakeBus()
    session = actions.Session(FakeCompositor("Hyprland is gone"), lambda: cast("Gio.DBusConnection", bus))
    with caplog.at_level(logging.ERROR, logger=actions.__name__):
        session.run(Action.LOG_OUT)
        session.run(Action.RESTART)
        callback = bus.done[0]
        assert callable(callback)
        callback(Answer(GLib.Error("Interactive authentication required.")), None)
        callback(Answer(), None)  # a successful reply logs nothing

    def unreachable() -> Gio.DBusConnection:
        message = "no system bus"
        raise GLib.Error(message)

    with caplog.at_level(logging.ERROR, logger=actions.__name__):
        actions.Session(FakeCompositor(), unreachable).run(Action.SLEEP)
    messages = [r.getMessage() for r in caplog.records]
    assert messages == [
        "the power menu could not end the session",
        "logind refused Reboot: Interactive authentication required.",
        "the power menu could not reach logind for Suspend: no system bus",
    ]


def test_hyprland_exits_with_its_lua_dispatcher() -> None:
    sent: list[list[str]] = []

    def hyprctl(args: Sequence[str]) -> str:
        sent.append(list(args))
        return "ok"

    hyprland.Hyprland(hyprctl).exit_session()
    assert sent == [["dispatch", "hl.dsp.exit()"]]
    with pytest.raises(CompositorError, match="Hyprland did not exit: no such dispatcher"):
        hyprland.Hyprland(lambda _args: "no such dispatcher").exit_session()
