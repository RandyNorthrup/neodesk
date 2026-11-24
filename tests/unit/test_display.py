"""AC-DISPLAY-1/2: monitor changes are validated, applied and undone unless kept; brightness and night light."""

import time
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path

import pytest
from gi.repository import GLib
from hypothesis import given
from hypothesis import strategies as st

from neodesk.compositor.base import Mode, Monitor
from neodesk.compositor.hyprland_settings import LuaValue
from neodesk.settings import arrangement
from neodesk.settings import controls as c
from neodesk.settings.backends import display as dsp
from neodesk.settings.pages import display as display_page
from neodesk.ui import prompt

FAST = Mode(2560, 1600, 120.0)
SLOW = Mode(2560, 1600, 60.0)
SMALL = Mode(1280, 800, 60.0)


def monitor(name: str, x: int = 0, *, enabled: bool = True, mode: Mode = SLOW, mirror: str | None = None) -> Monitor:
    return Monitor(name, f"{name} panel", mode, (FAST, SLOW, SMALL), x, 0, 2.0, 0, False, enabled, False, mirror)


class Screens:
    def __init__(self, *monitors: Monitor) -> None:
        self.list = list(monitors)
        self.applied: list[tuple[str, dict[str, LuaValue]]] = []

    def __call__(self) -> list[Monitor]:
        return self.list

    def apply(self, name: str, fields: Mapping[str, LuaValue]) -> None:
        self.applied.append((name, dict(fields)))

    def last(self) -> tuple[str, dict[str, LuaValue]]:  # a call, so each check reads the list afresh
        return self.applied[-1]


def test_snap_places_beside_and_aligns() -> None:
    laptop = c.Screen("eDP-1", 0, 0, 1280, 800)
    tv = c.Screen("HDMI-A-1", 0, 0, 1920, 1080)
    assert arrangement.snap(tv, 1400, 40, [laptop]) == (1280, 0)  # right of it, tops aligned
    assert arrangement.snap(tv, -2000, 500, [laptop]) == (-1920, 500)  # left, too far down to align
    assert arrangement.snap(tv, 3000, 4000, [laptop]) == (1180, 800)  # far away: below, sharing 100 px of edge
    assert arrangement.snap(tv, 100, 900, [laptop]) == (100, 800)  # below
    assert arrangement.snap(tv, 5, 5, []) == (0, 0)


screens = st.builds(
    c.Screen,
    st.just("other"),
    st.integers(-3000, 3000),
    st.integers(-3000, 3000),
    st.integers(640, 3840),
    st.integers(480, 2160),
)


@given(
    others=st.lists(screens, min_size=1, max_size=3, unique_by=lambda s: (s.x, s.y)),
    x=st.integers(-6000, 6000),
    y=st.integers(-6000, 6000),
)
def test_a_dropped_screen_touches_another_and_overlaps_none_when_there_is_room(
    others: list[c.Screen], x: int, y: int
) -> None:
    moving = c.Screen("moving", 0, 0, 1920, 1080)
    nx, ny = arrangement.snap(moving, x, y, others)
    placed = c.Screen("moving", nx, ny, moving.width, moving.height)
    shared = arrangement.SHARED_PX
    touching = any(
        (
            placed.x in {o.x + o.width, o.x - placed.width}
            and min(placed.y + placed.height, o.y + o.height) - max(placed.y, o.y) >= shared
        )
        or (
            placed.y in {o.y + o.height, o.y - placed.height}
            and min(placed.x + placed.width, o.x + o.width) - max(placed.x, o.x) >= shared
        )
        for o in others
    )
    assert touching
    if len(others) == 1:  # one screen always leaves a free side
        assert not arrangement._overlaps(placed, others[0])


def test_changes_are_validated_before_they_reach_the_compositor() -> None:
    fake = Screens(monitor("eDP-1"), monitor("HDMI-A-1", 1280))
    display = dsp.Display(fake, fake.apply)
    for change, message in (
        ({"mode": "800x600@60.00"}, "does not offer"),
        ({"scale": 1.1}, "scale is one of"),
        ({"transform": 4}, "rotation is"),
        ({"mirror": "eDP-1"}, "cannot mirror"),
    ):
        with pytest.raises(c.SettingError, match=message):
            display.change("eDP-1", **change)
    with pytest.raises(c.SettingError, match="not connected"):
        display.change("DP-9", scale=1.0)
    assert fake.applied == []


def test_a_change_keeps_the_other_fields_and_returns_the_previous_ones() -> None:
    fake = Screens(monitor("eDP-1"), monitor("HDMI-A-1", 1280, mirror="eDP-1"))
    display = dsp.Display(fake, fake.apply)
    change = display.change("eDP-1", mode="2560x1600@120.00")
    assert fake.last() == (
        "eDP-1",
        {"mode": "2560x1600@120.00", "position": "0x0", "scale": 2.0, "transform": 0, "vrr": 0},
    )
    display.change("HDMI-A-1", mirror="")
    assert "mirror" not in fake.last()[1]
    display.revert(change)
    assert fake.last() == (
        "eDP-1",
        {"mode": "2560x1600@60.00", "position": "0x0", "scale": 2.0, "transform": 0, "vrr": 0},
    )


def test_the_last_screen_cannot_be_turned_off_but_a_disabled_one_can_come_back() -> None:
    fake = Screens(monitor("eDP-1"), monitor("HDMI-A-1", 1280, enabled=False))
    display = dsp.Display(fake, fake.apply)
    with pytest.raises(c.SettingError, match="last screen"):
        display.change("eDP-1", disabled=True)
    change = display.change("HDMI-A-1", scale=1.0)
    assert fake.applied[-1] == ("HDMI-A-1", {"mode": "preferred", "position": "auto", "scale": 1.0})
    assert change.previous == {"disabled": True}


class Asker:
    def __init__(self) -> None:
        self.asked: list[prompt.Question] = []
        self.withdrawn: list[prompt.Question] = []


def page_with(fake: Screens, tmp_path: Path) -> tuple[display_page.DisplayPage, Asker]:
    asker = Asker()
    page = display_page.DisplayPage(
        dsp.Display(fake, fake.apply), dsp.Sunset(tmp_path, lambda _a: ""), asker.asked.append, asker.withdrawn.append
    )
    return page, asker


def spin_until(done: Callable[[], object], seconds: float = 2.0) -> bool:
    context, deadline = GLib.MainContext.default(), time.monotonic() + seconds
    while not done() and time.monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        time.sleep(0.01)
    return bool(done())


def test_unkept_changes_are_undone(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(dsp, "REVERT_S", 0.05)
    fake = Screens(monitor("eDP-1"))
    page, asker = page_with(fake, tmp_path)
    page.change(scale=1.5)
    page.change(scale=1.25)  # a second change before answering: a revert still goes back to the original
    assert len(asker.asked) == 2
    assert asker.withdrawn == asker.asked[:1]
    assert spin_until(lambda: len(fake.applied) == 3)
    assert fake.applied[-1][1]["scale"] == 2.0
    assert asker.withdrawn == asker.asked  # the question goes away when the time is up
    assert page.pending is None


def test_kept_changes_stay_and_cancel_reverts_at_once(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(dsp, "REVERT_S", 0.05)
    fake = Screens(monitor("eDP-1"))
    page, asker = page_with(fake, tmp_path)
    page.change(scale=1.5)
    asker.asked[-1].on_answer(prompt.Answer({}, remember=False))
    assert not spin_until(lambda: len(fake.applied) > 1, 0.2)
    page.change(transform=1)
    asker.asked[-1].on_answer(None)
    assert fake.applied[-1][1]["transform"] == 0
    assert page.timer is None


def test_page_choices(tmp_path: Path) -> None:
    fake = Screens(monitor("eDP-1", mode=FAST), monitor("HDMI-A-1", 1280))
    page, _ = page_with(fake, tmp_path)
    assert display_page.resolutions(fake.list[0]) == [
        ("2560x1600@120.00", "2560 x 1600"),
        ("1280x800@60.00", "1280 x 800"),
    ]
    assert display_page.resolution(fake.list[0]) == "2560x1600@120.00"
    assert display_page.rates(fake.list[0]) == [("2560x1600@120.00", "120.00 Hz"), ("2560x1600@60.00", "60.00 Hz")]
    assert page.mirror_options() == [("", "Off"), ("HDMI-A-1", "Copy HDMI-A-1 panel")]
    assert page.arrangement() == [c.Screen("eDP-1", 0, 0, 1280, 800), c.Screen("HDMI-A-1", 1280, 0, 1280, 800)]
    page.move("HDMI-A-1", -1280, 0)
    assert fake.applied[-1] == ("HDMI-A-1", {**dsp.fields_of(fake.list[1]), "position": "-1280x0"})
    page.select("nothing")
    assert page.screen().name == "eDP-1"


def test_brightness_reads_sysfs_and_sets_through_logind(tmp_path: Path) -> None:
    panel = tmp_path / "intel_backlight"
    panel.mkdir()
    (panel / "max_brightness").write_text("400\n", encoding="utf-8")
    (panel / "brightness").write_text("100\n", encoding="utf-8")
    calls: list[tuple[object, ...]] = []

    class Bus:
        def call_sync(self, *args: object) -> None:
            calls.append(args)

    display = dsp.Display(list, lambda _n, _f: None, Bus(), tmp_path)  # type: ignore[arg-type]
    assert display.brightness() == 25
    display.set_brightness(50)
    assert calls[0][3] == "SetBrightness"
    assert calls[0][4].unpack() == ("backlight", "intel_backlight", 200)  # type: ignore[attr-defined]
    with pytest.raises(c.SettingError, match="1 to 100"):
        display.set_brightness(0)
    nothing = dsp.Display(list, lambda _n, _f: None, Bus(), tmp_path / "none")  # type: ignore[arg-type]
    assert nothing.brightness() is None
    with pytest.raises(c.SettingError, match="cannot be adjusted"):
        nothing.set_brightness(50)


def light(folder: Path) -> Path:
    """A backlight's sysfs folder at half its range."""
    folder.mkdir(parents=True)
    (folder / "max_brightness").write_text("400\n", encoding="utf-8")
    (folder / "brightness").write_text("200\n", encoding="utf-8")
    return folder


def test_the_backlight_belongs_to_its_connector_or_else_to_the_built_in_screen(tmp_path: Path) -> None:
    """A raw backlight lights the connector it sits in; an ACPI or firmware one, the built-in (eDP/LVDS/DSI) screen."""
    laptop_and_acer = Screens(monitor("eDP-1"), monitor("DP-1", 1280))
    firmware = tmp_path / "firmware"
    light(firmware / "acpi_video0")
    assert dsp.Display(laptop_and_acer, laptop_and_acer.apply, backlight=firmware).backlit_screen() == "eDP-1"
    desktop = Screens(monitor("DP-1"), monitor("HDMI-A-1", 1920))
    assert dsp.Display(desktop, desktop.apply, backlight=firmware).backlit_screen() is None, "no built-in screen"
    raw = tmp_path / "raw"
    raw.mkdir()
    (raw / "intel_backlight").symlink_to(light(tmp_path / "devices" / "card1" / "card1-eDP-2" / "intel_backlight"))
    two_panels = Screens(monitor("eDP-1"), monitor("eDP-2", 1280))
    assert dsp.Display(two_panels, two_panels.apply, backlight=raw).backlit_screen() == "eDP-2", "its own connector"
    unplugged = Screens(monitor("eDP-1"))
    assert dsp.Display(unplugged, unplugged.apply, backlight=raw).backlit_screen() is None, "its screen is not here"
    nothing = dsp.Display(laptop_and_acer, laptop_and_acer.apply, backlight=tmp_path / "none")
    assert nothing.backlit_screen() is None


def test_brightness_shows_only_with_the_screen_it_lights(tmp_path: Path) -> None:
    """The Screen section changes the screen chosen in it: Brightness is there only for the screen it lights."""
    fake = Screens(monitor("eDP-1"), monitor("DP-1", 1280))
    light(tmp_path / "lights" / "acpi_video0")
    page = display_page.DisplayPage(
        dsp.Display(fake, fake.apply, backlight=tmp_path / "lights"),
        dsp.Sunset(tmp_path, lambda _a: ""),
        lambda _q: None,
        lambda _q: None,
    )
    brightness = next(control for control in page.basic()[0].controls if control.label == "Brightness")
    assert isinstance(brightness, c.Slider)
    assert brightness.shown is not None
    assert brightness.shown(), "the built-in screen is chosen first"
    page.select("DP-1")
    assert not brightness.shown(), "the Acer's brightness is not the backlight's"
    page.select("eDP-1")
    assert brightness.shown()


def test_night_light_schedule_is_written_and_applied(tmp_path: Path) -> None:
    calls: list[list[str]] = []

    def run(args: Sequence[str]) -> str:
        calls.append(list(args))
        return ""

    sunset = dsp.Sunset(tmp_path, run)
    (tmp_path / "hypr").mkdir()
    (tmp_path / "hypr" / "hyprsunset.conf").write_text("# mine\n", encoding="utf-8")
    assert sunset.read() == dsp.NightLight(False, 4000, "20:00", "07:00")
    sunset.write(dsp.NightLight(True, 3500, "21:30", "06:45"))
    assert sunset.read() == dsp.NightLight(True, 3500, "21:30", "06:45")
    assert (tmp_path / "hypr" / "hyprsunset.conf.before-neodesk").read_text(encoding="utf-8") == "# mine\n"
    sunset.write(dsp.NightLight(False, 3500, "21:30", "06:45"))
    assert (tmp_path / "hypr" / "hyprsunset.conf.before-neodesk").read_text(encoding="utf-8") == "# mine\n"
    assert calls == [
        ["systemctl", "--user", "enable", "hyprsunset.service"],
        ["systemctl", "--user", "restart", "hyprsunset.service"],
        ["systemctl", "--user", "disable", "--now", "hyprsunset.service"],
    ]
    for bad, message in (
        (dsp.NightLight(True, 900, "21:00", "07:00"), "1500 to 6500"),
        (dsp.NightLight(True, 4000, "25:00", "07:00"), "not a time"),
    ):
        with pytest.raises(c.SettingError, match=message):
            sunset.write(bad)
