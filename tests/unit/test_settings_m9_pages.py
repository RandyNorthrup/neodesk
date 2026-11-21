"""AC-KEYS-1/2, AC-TIME-1/2 (pages): each control reaches its backend; the shortcut editor's rows work."""

from pathlib import Path
from typing import Any

import pytest
from gi.repository import Gio

from neodesk import paths
from neodesk.compositor.hyprland_settings import LuaValue, Store
from neodesk.settings import controls as c
from neodesk.settings.backends import datetime_backend as dtb
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends.backlight import Backlight
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.pages import datetime_page
from neodesk.settings.pages import keyboard as keyboard_page
from tests.settings_fakes import FakeEnv, keyfile_interface


def controls(sections: list[c.Section]) -> dict[str, Any]:
    return {control.label: control for s in sections for control in s.controls}


@pytest.fixture
def page(keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]], tmp_path: Path) -> keyboard_page.KeyboardPage:
    light = tmp_path / "leds" / "apple::kbd_backlight"
    light.mkdir(parents=True)
    (light / "max_brightness").write_text("255", encoding="utf-8")
    (light / "brightness").write_text("51", encoding="utf-8")
    return keyboard_page.KeyboardPage(keyboard_setup[0], Backlight("leds", tmp_path / "leds", "kbd_backlight"))


def test_keyboard_basic_and_layouts(page: keyboard_page.KeyboardPage) -> None:
    found = controls([*page.basic(), *page.advanced()])
    assert found["Layout"].options() == [("us", "English (US)"), ("fr", "French"), ("de", "German")]
    found["Add a layout"].set("de")
    found["Layout"].set("de")
    assert found["Layouts in use"].get() == ["de", "us"]
    assert found["Layouts in use"].describe("de") == "German"
    found["Layouts in use"].set(["us"])
    found["Repeat delay"].set(250)
    found["Natural scrolling"].set(True)
    found["Pointer speed"].set(0.34)
    assert (found["Repeat delay"].get(), found["Natural scrolling"].get(), found["Pointer speed"].get()) == (
        250,
        True,
        0.3,
    )
    found["Caps Lock acts as"].set("caps:escape")
    assert found["Caps Lock acts as"].get() == "caps:escape"
    assert found["Keyboard backlight"].get() == 20
    found["Swipe three fingers to switch workspaces"].set(True)
    assert found["Swipe three fingers to switch workspaces"].get() is True


def test_shortcut_rows(page: keyboard_page.KeyboardPage) -> None:
    rows = {r.title: r for r in controls(page.advanced())["Shortcuts"].rows()}
    actions = {a.label: a for a in rows["SUPER + R"].actions}
    assert list(actions) == ["Command", "Keys", "Remove"]
    assert [a.label for a in rows["SUPER + left"].actions] == ["Remove"]  # not a command: only removable
    assert actions["Command"].run("evince") == "SUPER + R now runs evince"
    rows = {r.title: r for r in controls(page.advanced())["Shortcuts"].rows()}
    assert rows["SUPER + R"].detail == "evince (made in NeoDesk)"
    keys = next(a for a in rows["SUPER + R"].actions if a.label == "Keys")
    assert keys.run("super + o") == "evince moved to SUPER + O"
    add = next(a for a in rows["New shortcut"].actions if a.label == "Add")
    assert add.run("SUPER + B = firefox") == "SUPER + B runs firefox"
    with pytest.raises(c.SettingError, match="'=', then the command"):
        add.run("SUPER + B firefox")
    changed = controls(page.advanced())["Changed shortcuts"].rows()
    assert [r.title for r in changed] == ["SUPER + R"]
    assert changed[0].actions[0].run("") == "SUPER + R is back as you wrote it"


class FakeDateTime:
    def __init__(self) -> None:
        self.zone, self.auto, self.clock, self.servers, self.loc = "Etc/UTC", True, "24h", "", "C.UTF-8"
        self.set_at: list[object] = []

    def timezones(self) -> list[str]:
        return ["Etc/UTC", "America/New_York"]

    def timezone(self) -> str:
        return self.zone

    def set_timezone(self, zone: str) -> None:
        self.zone = zone

    def automatic(self) -> bool:
        return self.auto

    def set_automatic(self, on: bool) -> None:  # noqa: FBT001
        self.auto = on

    def set_time(self, when: object) -> None:
        self.set_at.append(when)

    def time_servers(self) -> str:
        return self.servers

    def set_time_servers(self, servers: str) -> None:
        self.servers = servers

    def clock_format(self) -> str:
        return self.clock

    def set_clock_format(self, value: str) -> None:
        self.clock = value

    def time_locale(self) -> str:
        return self.loc

    def set_time_locale(self, name: str) -> None:
        self.loc = name


def test_date_and_time_page(monkeypatch: pytest.MonkeyPatch) -> None:
    backend = FakeDateTime()
    monkeypatch.setattr(dtb, "installed_locales", lambda: ["C.UTF-8", "de_DE.UTF-8"])
    monkeypatch.setattr(dtb, "locale_facts", lambda name: ("31.12.26", "Monday") if name == "de_DE.UTF-8" else None)
    page = datetime_page.DateTimePage(backend)  # type: ignore[arg-type]
    found = controls([*page.basic(), *page.advanced()])
    assert found["Time zone"].options()[1] == ("America/New_York", "America/New York")
    found["Time zone"].set("America/New_York")
    found["Set the time automatically"].set(False)
    found["Clock"].set("12h")
    found["Time servers"].set("time.example")
    found["Date and time"].set("2026-12-31 21:30")
    assert (backend.zone, backend.auto, backend.clock, backend.servers) == (
        "America/New_York",
        False,
        "12h",
        "time.example",
    )
    assert str(backend.set_at[0])[:16] == "2026-12-31 21:30"
    with pytest.raises(c.SettingError, match="2026-12-31 21:30"):
        found["Date and time"].set("tomorrow")
    assert found["Date format and first day of the week"].options() == [
        ("C.UTF-8", "C.UTF-8 (not installed)"),
        ("de_DE.UTF-8", "31.12.26 · weeks start on Monday (de_DE.UTF-8)"),
    ]
    assert len(found["Date and time"].get()) == len("2026-12-31 21:30")


# The gaps in the Settings criteria (PLAN.md assessment 2026-11-20): each control through its page.


def live_page(store: Store, running: dict[str, LuaValue], lst: Path, light: Backlight | None = None) -> dict[str, Any]:
    """The keyboard page over NeoDesk's Hyprland settings ``store`` and a running Hyprland reporting ``running``."""
    keyboard = kb.Keyboard(store, running.get, store.hyprland_lua, lst)
    view = keyboard_page.KeyboardPage(keyboard, light or Backlight("leds", lst.parent / "no-leds"))
    return controls([*view.basic(), *view.advanced()])


def option_lua(path: str, value: str) -> str:
    """The Lua that sets one nested input option in the running Hyprland, as the store sends it."""
    *tables, key = path.split(":")
    opening = "".join(f"{'    ' * depth}{name} = {{\n" for depth, name in enumerate(tables, start=1))
    closing = "".join(f"{'    ' * depth}}},\n" for depth in range(len(tables), 0, -1))
    return f"hl.config({{\n{opening}{'    ' * (len(tables) + 1)}{key} = {value},\n{closing}}})"


def test_tap_to_click_and_repeat_rate(
    keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]], xdg_env: paths.XdgDirs
) -> None:
    """AC-INPUT-1: Tap to click and Repeat rate change Hyprland now and next session, and follow its own value."""
    keyboard, store, applied, _ = keyboard_setup
    running: dict[str, LuaValue] = {"input:touchpad:tap_to_click": False, "input:repeat_rate": 30}
    found = live_page(store, running, keyboard.lst)
    assert (found["Tap to click"].get(), found["Repeat rate"].get()) == (False, 30), "what Hyprland has"
    running["input:touchpad:tap_to_click"] = True  # changed elsewhere (hyprland.lua, hyprctl keyword)
    assert found["Tap to click"].get() is True
    found["Tap to click"].set(False)
    found["Repeat rate"].set(45.0)
    assert applied[-2:] == [option_lua("input:touchpad:tap_to_click", "false"), option_lua("input:repeat_rate", "45")]
    count = len(applied)
    for bad in (5.0, 81.0):
        with pytest.raises(c.SettingError, match="repeat rate is 10 to 80"):
            found["Repeat rate"].set(bad)
    assert len(applied) == count, "a rejected rate is not sent to Hyprland"
    # The next session: Hyprland loads NeoDesk's file from hyprland.lua; a new Settings reads the saved values.
    generated = store.lua_path.read_text(encoding="utf-8")
    assert "tap_to_click = false" in generated
    assert "repeat_rate = 45" in generated
    assert f'dofile("{store.lua_path}")' in store.hyprland_lua.read_text(encoding="utf-8")
    restarted = live_page(Store(xdg_env, applied.append), {"input:touchpad:tap_to_click": True}, keyboard.lst)
    assert (restarted["Tap to click"].get(), restarted["Repeat rate"].get()) == (False, 45)


def test_switch_shortcut_typing_and_acceleration(
    keyboard_setup: tuple[kb.Keyboard, Store, list[str], list[int]], xdg_env: paths.XdgDirs
) -> None:
    """AC-INPUT-2: switch-layout key, disable while typing and acceleration reach Hyprland; bad values do not."""
    keyboard, store, applied, _ = keyboard_setup
    running: dict[str, LuaValue] = {"input:kb_options": "ctrl:swapcaps", "input:accel_profile": "flat"}
    found = live_page(store, running, keyboard.lst)
    assert found["Pointer acceleration"].get() == "flat", "what Hyprland has"
    assert found["Switch layout with"].get() == ""
    found["Switch layout with"].set("grp:alt_shift_toggle")
    assert applied[-1] == option_lua("input:kb_options", '"ctrl:swapcaps,grp:alt_shift_toggle"'), "others kept"
    found["Switch layout with"].set("grp:win_space_toggle")
    assert applied[-1] == option_lua("input:kb_options", '"ctrl:swapcaps,grp:win_space_toggle"'), "one switch key"
    found["Disable while typing"].set(False)
    assert applied[-1] == option_lua("input:touchpad:disable_while_typing", "false")
    found["Pointer acceleration"].set("adaptive")
    assert applied[-1] == option_lua("input:accel_profile", '"adaptive"')
    count = len(applied)
    for label, bad, why in (
        ("Switch layout with", "grp:bogus", "not a choice"),
        ("Switch layout with", "caps:escape", "not a choice"),  # a Caps Lock option, not a switch key
        ("Pointer acceleration", "custom", "not a pointer acceleration profile"),
        ("Pointer acceleration", "", "not a pointer acceleration profile"),
    ):
        with pytest.raises(c.SettingError, match=why):
            found[label].set(bad)
    assert len(applied) == count, "nothing rejected reaches Hyprland"
    restarted = live_page(Store(xdg_env, applied.append), {}, keyboard.lst)
    shown = (
        restarted["Switch layout with"].get(),
        restarted["Disable while typing"].get(),
        restarted["Pointer acceleration"].get(),
    )
    assert shown == ("grp:win_space_toggle", False, "adaptive"), "kept for the next session"


def test_clock_format_is_kept_and_followed(tmp_path: Path) -> None:
    """AC-DATETIME-1: 12/24-hour is kept on disk across a restart, follows a change made elsewhere, refuses others."""
    store = tmp_path / "gsettings.ini"
    found = controls(datetime_page.DateTimePage(dtb.DateTime(keyfile_interface(store), FakeEnv())).basic())
    found["Clock"].set("12h")
    with pytest.raises(c.SettingError, match="12h or 24h"):
        found["Clock"].set("13h")
    restarted = controls(datetime_page.DateTimePage(dtb.DateTime(keyfile_interface(store), FakeEnv())).basic())
    assert restarted["Clock"].get() == "12h"
    shared = Gio.memory_settings_backend_new()
    elsewhere = Gio.Settings.new_with_backend(SCHEMA, shared)  # another program changing the desktop setting
    live = controls(
        datetime_page.DateTimePage(
            dtb.DateTime(Interface(Gio.Settings.new_with_backend(SCHEMA, shared)), FakeEnv())
        ).basic()
    )
    elsewhere.set_string("clock-format", "12h")
    assert live["Clock"].get() == "12h"
    elsewhere.set_string("clock-format", "24h")
    assert live["Clock"].get() == "24h"
