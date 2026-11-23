"""AC-KEYS-1/2: input options, layouts, XKB options, gestures and the shortcut editor round-trip Hyprland."""

from pathlib import Path

import pytest

from neodesk.compositor.hyprland_settings import Bind, Store
from neodesk.settings import controls as c
from neodesk.settings.backends import keyboard as kb
from tests.unit.keyboard_data import USER_LUA


def test_options_come_from_neodesk_then_the_running_hyprland(
    keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]],
) -> None:
    keyboard, _store, applied, _ = keyboard_setup
    assert keyboard.get("input", "repeat_delay") == 600
    keyboard.set("input", "repeat_delay", value=300)
    assert keyboard.get("input", "repeat_delay") == 300
    assert applied[-1] == "hl.config({\n    input = {\n        repeat_delay = 300,\n    },\n})"
    assert keyboard.get("input", "touchpad", "natural_scroll") is None


def test_layouts_are_validated_and_ordered(keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]]) -> None:
    keyboard, *_ = keyboard_setup
    assert kb.layouts(keyboard.lst) == [("us", "English (US)"), ("de", "German"), ("fr", "French")]
    assert kb.layouts(Path("/nonexistent")) == [("us", "English (US)")]
    keyboard.set_layouts(["de", "us"])
    assert keyboard.current_layouts() == ["de", "us"]
    for bad in ([], ["xx"], ["us", "de", "fr", "us", "de"]):
        with pytest.raises(c.SettingError, match="known layouts"):
            keyboard.set_layouts(bad)


def test_xkb_groups_replace_only_their_own_option(
    keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]],
) -> None:
    keyboard, *_ = keyboard_setup
    keyboard.set_group("caps", "caps:escape")
    keyboard.set_group("compose", "compose:ralt")
    keyboard.set_group("caps", "ctrl:nocaps")
    assert keyboard.xkb_options() == ["ctrl:swapcaps", "compose:ralt", "ctrl:nocaps"]  # unknown options kept
    assert (keyboard.group("caps"), keyboard.group("switch")) == ("ctrl:nocaps", "")
    keyboard.set_group("compose", "")
    assert keyboard.xkb_options() == ["ctrl:swapcaps", "ctrl:nocaps"]
    with pytest.raises(c.SettingError, match="not a choice"):
        keyboard.set_group("caps", "compose:ralt")


def test_workspace_swipe(keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]]) -> None:
    keyboard, store, _, reloads = keyboard_setup
    keyboard.set_workspace_swipe(True)
    assert keyboard.workspace_swipe()
    assert 'hl.gesture({\n    fingers = 3,\n    direction = "horizontal",\n    action = "workspace",\n})' in (
        store.lua_path.read_text(encoding="utf-8")
    )
    keyboard.set_workspace_swipe(False)
    assert not keyboard.workspace_swipe()
    assert reloads == [1, 1]


def test_user_shortcuts_are_read_as_written() -> None:
    found = {s.keys: s for s in kb.user_shortcuts(USER_LUA)}
    assert list(found) == ["SUPER + Return", "SUPER + R", "SUPER + left", "SUPER + G", "SUPER + E"]
    assert found["SUPER + R"] == kb.Shortcut("SUPER + R", "papers", "papers", yours=True)
    assert (found["SUPER + left"].action, found["SUPER + left"].command) == ("focus", None)
    assert found["SUPER + G"].action == "Lua"
    assert found["SUPER + E"].command == 'notify-send "hi there"'


def test_editing_a_user_shortcut_overrides_it_and_reset_gives_it_back(
    keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]],
) -> None:
    keyboard, store, _, reloads = keyboard_setup
    keyboard.set_shortcut("super + r", "evince", replacing="SUPER + R")
    keyboard.set_shortcut("super+shift+b", "firefox")
    keyboard.set_shortcut("SUPER + L", "papers", replacing="SUPER + R")  # moving it again keeps one binding
    lua = store.lua_path.read_text(encoding="utf-8")
    assert 'hl.unbind("SUPER + R")' in lua
    assert 'hl.bind("SUPER + L", hl.dsp.exec_cmd("papers"))' in lua
    assert lua.count("hl.bind(") == 2
    shown = {s.keys: (s.action, s.yours) for s in keyboard.shortcuts()}
    assert "SUPER + R" not in shown
    assert shown["SUPER + SHIFT + B"] == ("firefox", False)
    assert shown["SUPER + Return"] == ("kitty", True)
    assert keyboard.changed() == ["SUPER + R"]
    assert keyboard.remove_shortcut("SUPER + Return") == "SUPER + Return removed"
    assert keyboard.reset_shortcut("SUPER + R") == "SUPER + R is back as you wrote it"
    assert {s.keys for s in keyboard.shortcuts()} >= {"SUPER + R", "SUPER + SHIFT + B"}
    assert keyboard.changed() == ["SUPER + Return"]
    assert store.settings.shortcuts == [Bind("SUPER + SHIFT + B", "firefox"), Bind("SUPER + L", "papers")]
    assert len(reloads) == 5
    assert (Path(store.hyprland_lua).read_text(encoding="utf-8")).startswith(
        USER_LUA
    )  # the user's file only gains the include


@pytest.mark.parametrize(
    ("keys", "command"), [("SUPER +", "x"), ("SUPER + T; rm", "x"), ("SUPER + T", ""), ("SUPER + T", "a\nb")]
)
def test_bad_shortcuts_are_refused(
    keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]], keys: str, command: str
) -> None:
    keyboard, store, *_ = keyboard_setup
    with pytest.raises(c.SettingError):
        keyboard.set_shortcut(keys, command)
    assert store.settings.shortcuts == []


def test_a_command_with_a_lua_only_escape_is_shown_as_lua() -> None:
    """Defect fixed: an escape JSON does not know (Lua's escaped quote or number) failed the whole Shortcuts list."""
    text = (
        'hl.bind("SUPER + A", hl.dsp.exec_cmd("it\\\'s"))\n'
        'hl.bind("SUPER + B", hl.dsp.exec_cmd("\\065"))\n'
        'hl.bind("SUPER + C", hl.dsp.exec_cmd("ok \\"quoted\\""))\n'
    )
    found = {s.keys: s for s in kb.user_shortcuts(text)}
    assert found["SUPER + A"] == kb.Shortcut("SUPER + A", "Lua", None, yours=True)
    assert found["SUPER + B"] == kb.Shortcut("SUPER + B", "Lua", None, yours=True)
    assert found["SUPER + C"].command == 'ok "quoted"'
