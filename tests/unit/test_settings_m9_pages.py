"""AC-KEYS-1/2, AC-TIME-1/2 (pages): each control reaches its backend; the shortcut editor's rows work."""

from pathlib import Path
from typing import Any

import pytest

from neodesk.compositor.hyprland_settings import Store
from neodesk.settings import controls as c
from neodesk.settings.backends import datetime_backend as dtb
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends.backlight import Backlight
from neodesk.settings.pages import datetime_page
from neodesk.settings.pages import keyboard as keyboard_page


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
