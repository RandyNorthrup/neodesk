"""The clock flyout's text, layout and timedated reading, as desktop-menus' clock_menu wrote them."""

import datetime as dt
from pathlib import Path

import pytest
from gi.repository import Gio, GLib

from neodesk.bar import timedate
from neodesk.bar.flyouts import clock

WINTER = dt.datetime(2026, 1, 15, 12, 0, tzinfo=dt.UTC)
SUMMER = dt.datetime(2026, 7, 15, 12, 0, tzinfo=dt.UTC)


@pytest.mark.parametrize(
    ("zone", "moment", "expected"),
    [
        ("America/Los_Angeles", WINTER, ("PST", f"UTC{clock.MINUS}8")),
        ("America/Los_Angeles", SUMMER, ("PDT", f"UTC{clock.MINUS}7")),
        ("Asia/Kolkata", WINTER, ("IST", "UTC+5:30")),
        ("UTC", WINTER, ("UTC", "UTC")),
        ("America/Sao_Paulo", WINTER, ("", f"UTC{clock.MINUS}3")),  # tzdata has no abbreviation: "-03" is left out
        ("Nowhere/Atlantis", WINTER, ("", "")),
    ],
)
def test_zone_offsets_are_written_as_the_original_wrote_them(
    zone: str, moment: dt.datetime, expected: tuple[str, str]
) -> None:
    assert clock.zone_offset(zone, moment) == expected


def test_zone_text_and_city() -> None:
    assert clock.zone_city("America/Los_Angeles") == "Los Angeles"
    assert clock.zone_city("UTC") == "UTC"
    assert clock.zone_text("Nowhere/Atlantis") == "Atlantis · "


def test_the_calendar_always_shows_six_weeks_from_sunday() -> None:
    for year, month in ((2026, 2), (2026, 11), (2027, 5)):
        weeks = clock.month_weeks(year, month)
        assert len(weeks) == clock.WEEKS_SHOWN
        assert all(len(week) == 7 for week in weeks)
        assert all(week[0].weekday() == 6 for week in weeks)
        assert dt.date(year, month, 1) in weeks[0]
    assert clock.weekday_names() == ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]


@pytest.mark.parametrize(
    ("moment", "text"),
    [
        (dt.datetime(2026, 11, 20, 0, 5, 9, tzinfo=dt.UTC), ("12", "05", "09", "AM")),
        (dt.datetime(2026, 11, 20, 13, 7, 0, tzinfo=dt.UTC), (" 1", "07", "00", "PM")),
        (dt.datetime(2026, 11, 20, 10, 42, 7, tzinfo=dt.UTC), ("10", "42", "07", "AM")),
    ],
)
def test_clock_text(moment: dt.datetime, text: tuple[str, str, str, str]) -> None:
    assert clock.clock_text(moment) == text


def test_long_date_has_no_leading_zero() -> None:
    assert clock.long_date(dt.date(2026, 11, 5)) == "Thursday, November 5, 2026"


def test_a_one_digit_hour_takes_no_room() -> None:
    one, wide_one = clock.glyph_layout(" 1")
    two, wide_two = clock.glyph_layout("12")
    assert len(two) == len(one) + 1
    assert wide_two - wide_one == pytest.approx(clock.DIGIT_W * 1.28)
    assert clock.display_size()[0] > wide_two


@pytest.mark.parametrize(
    ("message", "shown"),
    [
        ("Failed to set time zone: Invalid or unknown time zone", "Set time zone: invalid or unknown time zone"),
        ("", "That did not work"),
    ],
)
def test_errors_read_as_the_original_showed_them(message: str, shown: str) -> None:
    assert clock.timedatectl_error(message) == shown


def test_timedated_properties() -> None:
    props: dict[str, object] = {"Timezone": "Asia/Kolkata", "NTP": True, "NTPSynchronized": False, "CanNTP": True}
    assert timedate.state_of(props) == timedate.TimeState("Asia/Kolkata", ntp=True, synced=False, can_ntp=True)
    assert timedate.state_of({}) == timedate.TimeState("UTC", ntp=False, synced=False, can_ntp=False)


def test_the_zone_comes_from_localtime(tmp_path: Path) -> None:
    zoneinfo = tmp_path / "usr/share/zoneinfo/Europe"
    zoneinfo.mkdir(parents=True)
    (zoneinfo / "Paris").write_bytes(b"TZif")
    link = tmp_path / "localtime"
    link.symlink_to(zoneinfo / "Paris")
    assert timedate.local_zone(str(link)) == "Europe/Paris"
    assert timedate.local_zone(str(tmp_path / "missing")) == "UTC"


def test_remote_errors_lose_gdbus_prefix() -> None:
    remote = Gio.DBusError.new_for_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Invalid time zone 'Mars'")
    assert remote.message.startswith("GDBus.Error:")  # what a failed call raises
    assert timedate.plain(remote) == "Invalid time zone 'Mars'"
    local: GLib.Error = GLib.Error.new_literal(
        Gio.io_error_quark(), "Timeout was reached", int(Gio.IOErrorEnum.TIMED_OUT)
    )
    assert timedate.plain(local) == "Timeout was reached"


def test_without_timedated_nothing_is_read_and_changes_say_why() -> None:
    source = timedate.TimeDate(None)
    source.refresh()
    assert source.state is None
    zones: list[list[str]] = []
    source.zones(zones.append)
    assert zones == [[]]
    told: list[str] = []
    source.set_timezone("Asia/Kolkata", told.append)
    assert told == ["Failed to set time zone: timedated is not available"]
