"""The clock flyout of the clock item, recreated from desktop-menus' clock_menu.

A glass digital clock, a month calendar and time & date settings:

  CLOCK          seven-segment hours and minutes (only lit segments are drawn), seconds, AM/PM and the full date
  CALENDAR       one month at a time; today is filled in rose gold. The arrow buttons, Page Up/Down or the scroll
                 wheel change the month, Home or "Today" jumps back. Clicking a day selects it (used by "Set").
  TIME & DATE    Set time automatically (NTP) on/off, time zone (searchable list), and, while automatic time is off,
                 set the date (the selected day) and time by hand.

The same widgets, CSS and behaviour as the original, inside the bar's process: changes go to systemd-timedated over
D-Bus (timedate.py) instead of running timedatectl, the clock ticks only while the flyout is open, and the state
follows timedated's signals as well as the original's 15 s refresh (timedated does not signal sync status).
"""

import calendar
import datetime as dt
import time
import zoneinfo
from collections.abc import Callable

import cairo
import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GLib", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.bar import timedate  # noqa: E402
from neodesk.bar.flyouts.frame import Anchor, Flyout, install_css  # noqa: E402

NAME = "clock-menu"
WEEK_STARTS = calendar.SUNDAY
WEEKS_SHOWN = 6  # a fixed height, so the flyout never jumps when paging
REFRESH_S = 15  # sync status (timedated does not signal it), as the original refreshed
TICK_SLACK_MS = 5  # tick just after the next second starts
MONTHS_PER_YEAR = 12
PREVIOUS, NEXT = "\u2039", "\u203a"  # single angle quotation marks, as the original's buttons showed them
MINUS = "\u2212"  # the original wrote offsets with a real minus sign
NOON = 12

# Seven-segment display: which segments light up for each digit.
#    a
#  f   b
#    g
#  e   c
#    d
SEGMENTS = {
    "0": "abcdef",
    "1": "bc",
    "2": "abged",
    "3": "abgcd",
    "4": "fgbc",
    "5": "afgcd",
    "6": "afgedc",
    "7": "abc",
    "8": "abcdefg",
    "9": "abcdfg",
    " ": "",
}
DIGIT_W, DIGIT_H, SEG_T = 34, 62, 7.5  # big digits (pixels)
SMALL_SCALE = 0.45  # seconds
SLANT = 0.07  # digital-watch italic
LIT_TOP, LIT_BOTTOM = (0.99, 0.90, 0.88), (0.80, 0.50, 0.56)  # light rose → rose gold
GLOW = (0.72, 0.43, 0.47)  # #b76e79
GLOW_PASSES = ((1.6, 0.06), (1.0, 0.10), (0.5, 0.16))  # (stroke width in segment thicknesses, alpha)
DISPLAY_TOP = 10
DISPLAY_PAD = 20

# The original's CSS, scoped to the flyout windows so nothing else in the bar's process is restyled.
CSS = """
window.dropdown .face { background: linear-gradient(180deg, rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.015) 55%,
                                    rgba(0, 0, 0, 0.18));
        border: 1px solid rgba(224, 191, 184, 0.16); border-radius: 16px; padding: 12px 16px 14px 16px;
        box-shadow: inset 0 1px rgba(255, 255, 255, 0.12); }
window.dropdown .ampm { font-size: 9pt; font-weight: bold; letter-spacing: 1px; color: transparent; }
window.dropdown .ampm.on { color: #f0d4cf; text-shadow: 0 0 6px rgba(183, 110, 121, 0.9); }
window.dropdown .date { font-size: 11.5pt; color: #f0d4cf; margin-top: 6px; }
window.dropdown .zone { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.dropdown .month { font-weight: bold; font-size: 11pt; color: #f0d4cf; }
window.dropdown .weekday { font-size: 8.5pt; color: rgba(224, 191, 184, 0.55); }
window.dropdown button.flat-button, window.dropdown button.day { background: none; border: none; box-shadow: none;
                                 color: #e0bfb8; outline: none; }
window.dropdown button.flat-button { min-width: 28px; min-height: 26px; padding: 0 6px; border-radius: 8px;
                     color: #b76e79; font-weight: bold; }
window.dropdown button.flat-button:hover, window.dropdown button.day:hover { background: rgba(224, 191, 184, 0.10); }
window.dropdown button.flat-button:focus-visible, window.dropdown button.day:focus-visible {
    box-shadow: inset 0 0 0 1px rgba(224, 191, 184, 0.55); }
window.dropdown button.today-button { font-size: 9pt; color: #e0bfb8; border: 1px solid rgba(183, 110, 121, 0.5); }
window.dropdown button.day { min-width: 36px; min-height: 30px; padding: 0; border-radius: 10px; font-size: 10pt; }
window.dropdown button.day.weekend { color: rgba(224, 191, 184, 0.72); }
window.dropdown button.day.other { color: rgba(224, 191, 184, 0.26); }
window.dropdown button.day.selected { box-shadow: inset 0 0 0 1px #e0bfb8; }
window.dropdown button.day.today { background: linear-gradient(180deg, #d79aa3, #b76e79); color: #1a0f12;
                   font-weight: bold; box-shadow: 0 0 10px rgba(183, 110, 121, 0.55); }
"""
_installed: set[Gdk.Display] = set()

type Now = Callable[[], dt.datetime]
type Point = tuple[float, float]


# ── text ──────────────────────────────────────────────────────────────────────────────────────────────────────────


def zone_city(zone: str) -> str:
    """The city part of a zone name, for people ("America/Los_Angeles" → "Los Angeles")."""
    return zone.rsplit("/", 1)[-1].replace("_", " ")


def zone_offset(zone: str, now: dt.datetime | None = None) -> tuple[str, str]:
    """The abbreviation and UTC offset of a zone (such as PST and UTC-8), at ``now`` (default: this moment)."""
    try:
        moment = (now or dt.datetime.now(dt.UTC)).astimezone(zoneinfo.ZoneInfo(zone))
    except zoneinfo.ZoneInfoNotFoundError, ValueError:
        return "", ""
    offset_delta = moment.utcoffset()
    minutes = int(offset_delta.total_seconds() // 60) if offset_delta is not None else 0
    sign = "+" if minutes >= 0 else MINUS
    hours, mins = divmod(abs(minutes), 60)
    offset = f"UTC{sign}{hours}" + (f":{mins:02d}" if mins else "") if minutes else "UTC"
    abbrev = moment.tzname() or ""
    return ("" if abbrev.lstrip("+-").isdigit() else abbrev), offset


def zone_text(zone: str) -> str:
    """The zone as the flyout shows it: city, abbreviation and offset (no abbreviation where the zone has none)."""
    abbrev, offset = zone_offset(zone)
    return f"{zone_city(zone)} · {abbrev + ', ' if abbrev else ''}{offset}"


def month_weeks(year: int, month: int) -> list[list[dt.date]]:
    """Six weeks of dates covering the month (a fixed height, so the flyout never jumps when paging)."""
    weeks = calendar.Calendar(WEEK_STARTS).monthdatescalendar(year, month)
    while len(weeks) < WEEKS_SHOWN:
        start = weeks[-1][-1] + dt.timedelta(days=1)
        weeks.append([start + dt.timedelta(days=i) for i in range(7)])
    return weeks


def weekday_names() -> list[str]:
    """Two-letter weekday names, from the first day of the week."""
    return [calendar.day_abbr[(WEEK_STARTS + i) % 7][:2] for i in range(7)]


def clock_text(now: dt.datetime) -> tuple[str, str, str, str]:
    """Hour (no leading zero, right-aligned), minutes, seconds and AM/PM."""
    hour = now.strftime("%I").lstrip("0").rjust(2)
    return hour, now.strftime("%M"), now.strftime("%S"), now.strftime("%p")


def long_date(day: dt.date) -> str:
    """The date written out, as Friday, November 20, 2026."""
    return day.strftime("%A, %B ") + str(day.day) + day.strftime(", %Y")


def timedatectl_error(message: str) -> str:
    """An error as the original showed it: timedatectl's message without "Failed to ", capitalised."""
    return message.strip().removeprefix("Failed to ").capitalize() or "That did not work"


# ── seven-segment drawing ─────────────────────────────────────────────────────────────────────────────────────────


def segment_paths(w: float, h: float, t: float, gap: float) -> dict[str, list[Point]]:
    """Polygon points for each segment of a digit ``w`` wide and ``h`` high with stroke thickness ``t``."""
    half = t / 2

    def horizontal(y: float) -> list[Point]:
        x0, x1 = half + gap, w - half - gap
        return [
            (x0, y),
            (x0 + half, y - half),
            (x1 - half, y - half),
            (x1, y),
            (x1 - half, y + half),
            (x0 + half, y + half),
        ]

    def vertical(x: float, y0: float, y1: float) -> list[Point]:
        y0, y1 = y0 + gap, y1 - gap
        return [
            (x, y0),
            (x + half, y0 + half),
            (x + half, y1 - half),
            (x, y1),
            (x - half, y1 - half),
            (x - half, y0 + half),
        ]

    mid = h / 2
    return {
        "a": horizontal(half),
        "g": horizontal(mid),
        "d": horizontal(h - half),
        "f": vertical(half, half, mid),
        "b": vertical(w - half, half, mid),
        "e": vertical(half, mid, h - half),
        "c": vertical(w - half, mid, h - half),
    }


def draw_digit(cr: cairo.Context[cairo.Surface], digit: str, w: float, h: float, t: float) -> None:
    """One digit, its lit segments glowing and filled with the rose gold gradient."""
    paths = segment_paths(w, h, t, gap=max(0.8, t * 0.14))
    lit = SEGMENTS.get(digit, "")

    def trace(points: list[Point]) -> None:
        cr.move_to(*points[0])
        for point in points[1:]:
            cr.line_to(*point)
        cr.close_path()

    for width, alpha in GLOW_PASSES:  # soft glow around lit segments
        for name in lit:
            trace(paths[name])
        cr.set_source_rgba(*GLOW, alpha)
        cr.set_line_width(t * width)
        cr.set_line_join(cairo.LINE_JOIN_ROUND)
        cr.stroke()
    gradient = cairo.LinearGradient(0, 0, 0, h)
    gradient.add_color_stop_rgb(0, *LIT_TOP)
    gradient.add_color_stop_rgb(1, *LIT_BOTTOM)
    for name in lit:
        trace(paths[name])
    cr.set_source(gradient)
    cr.fill()


def draw_colon(cr: cairo.Context[cairo.Surface], x: float, h: float, t: float) -> None:
    """The two dots between hours and minutes."""
    for y in (h * 0.32, h * 0.70):
        cr.rectangle(x - t / 2, y - t / 2, t, t)
    cr.set_source_rgb(*LIT_BOTTOM)
    cr.fill()


def glyph_layout(hour: str) -> tuple[list[tuple[str, str | int, float]], float]:
    """The x position of each glyph and the total width, for the hour shown (a blank leading digit takes no room)."""
    space = DIGIT_W * 0.28
    small_w = DIGIT_W * SMALL_SCALE * 1.1
    x = 0.0
    glyphs: list[tuple[str, str | int, float]] = []
    for char in hour.strip():
        glyphs.append(("big", char, x))
        x += DIGIT_W + space
    glyphs.append(("colon", ":", x + space * 0.4))
    x += space * 1.8
    for index in range(2):
        glyphs.append(("big", index, x))
        x += DIGIT_W + space
    x += space * 0.6
    for index in range(2):
        glyphs.append(("small", index, x))
        x += small_w + space * 0.6
    return glyphs, x - space * 0.6


def draw_display(cr: cairo.Context[cairo.Surface], width: float, hour: str, minute: str, second: str) -> None:
    """H:MM or HH:MM in big digits, then small seconds aligned to the bottom.

    Slanted like a digital watch and centred in ``width``.
    """
    glyphs, content = glyph_layout(hour)
    small_w, small_h = DIGIT_W * SMALL_SCALE * 1.1, DIGIT_H * SMALL_SCALE
    cr.translate((width - content - SLANT * DIGIT_H) / 2 + SLANT * DIGIT_H, DISPLAY_TOP)
    cr.transform(cairo.Matrix(1, 0, -SLANT, 1, 0, 0))
    for kind, char, x in glyphs:
        cr.save()
        if kind == "colon":
            draw_colon(cr, x, DIGIT_H, SEG_T * 0.95)
        elif kind == "big":
            cr.translate(x, 0)
            draw_digit(cr, char if isinstance(char, str) else minute[char], DIGIT_W, DIGIT_H, SEG_T)
        else:
            cr.translate(x, DIGIT_H - small_h)
            draw_digit(cr, second[int(char)], small_w, small_h, SEG_T * 0.55)
        cr.restore()


def display_size() -> tuple[int, int]:
    """Room for the widest time (two-digit hour) plus the glow and slant."""
    return int(glyph_layout("12")[1] + SLANT * DIGIT_H + DISPLAY_PAD), int(DIGIT_H + DISPLAY_PAD)


def _label(text: str = "", css: tuple[str, ...] = (), xalign: float = 0.0) -> Gtk.Label:
    widget = Gtk.Label(label=text, xalign=xalign)
    for name in css:
        widget.add_css_class(name)
    return widget


def _install_css(display: Gdk.Display) -> None:
    """The clock's own look, after the frame's (as the original appended it to the shared CSS)."""
    install_css(display)
    if display in _installed:
        return
    provider = Gtk.CssProvider()
    provider.load_from_string(CSS)
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    _installed.add(display)


# ── flyout ────────────────────────────────────────────────────────────────────────────────────────────────────────


class ClockFlyout:
    """The clock flyout, following timedated while it is open."""

    def __init__(self, source: timedate.TimeDate, anchor: Anchor | None, now: Now = dt.datetime.now) -> None:
        """The flyout for ``source``'s time and date, hanging from ``anchor``; ``now`` tells the time."""
        self.source, self.now = source, now
        self.flyout = Flyout(NAME, anchor, self._closed, align="center")
        today = now().date()
        self.year, self.month, self.selected, self.today = today.year, today.month, today, today
        self.updating = False  # set while the switch is moved to match timedated (not a change of the owner's)
        self._tick: int | None = None
        self.days: dict[Gtk.Button, dt.date] = {}
        self.zone_rows: dict[Gtk.ListBoxRow, tuple[str, str]] = {}  # row → (zone, search text)
        self.panel = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.panel.add_css_class("panel")  # the shared glass style (frame.CSS)
        self.stack = Gtk.Stack(
            transition_type=Gtk.StackTransitionType.SLIDE_LEFT_RIGHT,
            transition_duration=160,
            vhomogeneous=True,
            hhomogeneous=True,
        )
        main_page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        main_page.append(self._face())
        main_page.append(self._calendar())
        main_page.append(self._settings())
        self.stack.add_named(main_page, "main")
        self.stack.add_named(self._zones_page(), "zones")
        self.panel.append(self.stack)

    @property
    def is_open(self) -> bool:
        """Whether the flyout is on screen."""
        return self.flyout.is_open

    @property
    def zone(self) -> str:
        """The time zone: timedated's once it has answered, /etc/localtime's until then."""
        return self.source.state.timezone if self.source.state is not None else timedate.local_zone()

    # Building ---------------------------------------------------------------------------------------------------

    def _face(self) -> Gtk.Widget:
        face = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        face.add_css_class("face")
        top = Gtk.Box(spacing=8, halign=Gtk.Align.CENTER)
        self.display = Gtk.DrawingArea()
        width, height = display_size()
        self.display.set_content_width(width)
        self.display.set_content_height(height)
        self.shown = clock_text(self.now())
        self.display.set_draw_func(lambda _area, cr, w, _h: draw_display(cr, w, *self.shown[:3]))
        self.am, self.pm = _label("AM", ("ampm",)), _label("PM", ("ampm",))
        ampm = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, valign=Gtk.Align.CENTER)
        ampm.append(self.am)
        ampm.append(self.pm)
        top.append(self.display)
        top.append(ampm)
        face.append(top)
        self.date_label = _label("", ("date",), 0.5)
        self.zone_label = _label("", ("zone",), 0.5)
        face.append(self.date_label)
        face.append(self.zone_label)
        return face

    def _calendar(self) -> Gtk.Widget:
        cal = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        cal.set_margin_top(12)
        nav = Gtk.Box(spacing=4)
        prev_button, next_button = Gtk.Button(label=PREVIOUS), Gtk.Button(label=NEXT)
        self.today_button = Gtk.Button(label="Today")
        for button in (prev_button, next_button, self.today_button):
            button.add_css_class("flat-button")
        self.today_button.add_css_class("today-button")
        self.month_label = _label("", ("month",))
        self.month_label.set_hexpand(True)
        self.month_label.set_margin_start(4)
        nav.append(self.month_label)
        nav.append(self.today_button)
        nav.append(prev_button)
        nav.append(next_button)
        cal.append(nav)
        grid = Gtk.Grid(column_spacing=2, row_spacing=2, column_homogeneous=True)
        grid.set_margin_top(4)
        for col, name in enumerate(weekday_names()):
            grid.attach(_label(name, ("weekday",), 0.5), col, 0, 1, 1)
        self.day_buttons: list[Gtk.Button] = []
        for row in range(WEEKS_SHOWN):
            for col in range(7):
                button = Gtk.Button()
                button.add_css_class("day")
                button.connect("clicked", self.pick_day)
                grid.attach(button, col, row + 1, 1, 1)
                self.day_buttons.append(button)
        cal.append(grid)
        prev_button.connect("clicked", lambda *_: self.shift_month(-1))
        next_button.connect("clicked", lambda *_: self.shift_month(1))
        self.today_button.connect("clicked", lambda *_: self.go_today())
        scroll = Gtk.EventControllerScroll(
            flags=Gtk.EventControllerScrollFlags.VERTICAL | Gtk.EventControllerScrollFlags.DISCRETE
        )
        scroll.connect("scroll", self._scrolled)
        cal.add_controller(scroll)
        return cal

    def _settings(self) -> Gtk.Widget:
        settings = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        settings.append(_label("TIME & DATE", ("section",)))

        def setting_row(title: str, widget: Gtk.Widget) -> Gtk.Label:
            row = Gtk.Box(spacing=12)
            row.add_css_class("setting")
            text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, valign=Gtk.Align.CENTER)
            detail = _label("", ("setting-detail",))
            text.append(_label(title, ("setting-label",)))
            text.append(detail)
            row.append(text)
            widget.set_valign(Gtk.Align.CENTER)
            row.append(widget)
            settings.append(row)
            return detail

        self.auto_switch = Gtk.Switch()
        self.auto_detail = setting_row("Set time automatically", self.auto_switch)
        self.zone_button = Gtk.Button(label="Change…")
        self.zone_button.add_css_class("pill")
        self.zone_detail = setting_row("Time zone", self.zone_button)
        self.manual = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.manual.add_css_class("setting")
        self.manual_date = _label("", ("setting-label",))
        self.manual.append(self.manual_date)
        self.manual.append(_label("Pick the day on the calendar, then the time", ("setting-detail",)))
        self.manual.append(self._time_row())
        settings.append(self.manual)
        self.error_label = _label("", ("error",))
        self.error_label.set_wrap(True)
        self.error_label.set_max_width_chars(44)
        self.error_label.set_visible(False)
        settings.append(self.error_label)
        self.auto_switch.connect("notify::active", self.auto_toggled)
        self.zone_button.connect("clicked", lambda *_: self.open_zones())
        return settings

    def _time_row(self) -> Gtk.Widget:
        time_row = Gtk.Box(spacing=6)
        self.hour_spin = Gtk.SpinButton.new_with_range(1, 12, 1)
        self.minute_spin = Gtk.SpinButton.new_with_range(0, 59, 1)
        self.minute_spin.connect("output", _two_digits)
        for spin in (self.hour_spin, self.minute_spin):
            spin.set_wrap(True)
            spin.set_numeric(True)
            spin.set_width_chars(2)
        self.am_toggle, self.pm_toggle = Gtk.ToggleButton(label="AM"), Gtk.ToggleButton(label="PM")
        self.pm_toggle.set_group(self.am_toggle)
        set_button = Gtk.Button(label="Set")
        for button in (self.am_toggle, self.pm_toggle, set_button):
            button.add_css_class("pill")
        set_button.add_css_class("primary")
        time_row.append(self.hour_spin)
        time_row.append(_label(":", ("setting-label",)))
        time_row.append(self.minute_spin)
        time_row.append(self.am_toggle)
        time_row.append(self.pm_toggle)
        time_row.append(Gtk.Box(hexpand=True))
        time_row.append(set_button)
        set_button.connect("clicked", lambda *_: self.set_time())
        return time_row

    def _zones_page(self) -> Gtk.Widget:
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        head = Gtk.Box(spacing=6)
        back_button = Gtk.Button(label=PREVIOUS)
        back_button.add_css_class("flat-button")
        head.append(back_button)
        head.append(_label("Time zone", ("month",)))
        page.append(head)
        self.zone_search = Gtk.SearchEntry(placeholder_text="Search cities and regions")
        page.append(self.zone_search)
        self.zone_list = Gtk.ListBox(selection_mode=Gtk.SelectionMode.BROWSE)
        scroller = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        scroller.set_child(self.zone_list)
        page.append(scroller)
        self.zone_list.set_filter_func(self._zone_visible)
        self.zone_search.connect("search-changed", self._search_changed)
        self.zone_search.connect("activate", lambda *_: self.choose_zone(self._selected_or_first()))
        self.zone_list.connect("row-activated", lambda _list, row: self.choose_zone(row))
        back_button.connect("clicked", lambda *_: self.close_zones())
        return page

    # Opening and closing ----------------------------------------------------------------------------------------

    def open(self) -> None:
        """Show it, with the state already known; ask timedated for the current state and follow it."""
        if self.flyout.anchor is not None:
            _install_css(self.flyout.anchor.monitor.get_display())
        else:
            display = Gdk.Display.get_default()
            if display is not None:
                _install_css(display)
        self.render_calendar()
        self.manual_sync_date()
        self.manual_fill_now()
        self.show_state()
        self.source.listeners.append(self.show_state)
        self.source.refresh()
        self.tick()
        self.flyout.every(REFRESH_S, self.source.refresh)
        self.flyout.open(self.panel, self.on_key)

    def close(self) -> None:
        """Take it away."""
        self.flyout.close()

    def _closed(self, _action: object) -> None:
        if self.show_state in self.source.listeners:
            self.source.listeners.remove(self.show_state)
        if self._tick is not None:
            GLib.source_remove(self._tick)
            self._tick = None

    # The clock --------------------------------------------------------------------------------------------------

    def tick(self) -> bool:
        """Redraw the clock, and come back just after the next second starts."""
        self.redraw()
        now = self.now()
        self._tick = GLib.timeout_add(1000 - now.microsecond // 1000 + TICK_SLACK_MS, self.tick)
        return False

    def redraw(self) -> None:
        """The clock, date and zone as they are now (and the calendar when midnight passed while open)."""
        now = self.now()
        self.shown = clock_text(now)
        self.display.queue_draw()
        (self.am.remove_css_class if now.hour >= NOON else self.am.add_css_class)("on")
        (self.pm.add_css_class if now.hour >= NOON else self.pm.remove_css_class)("on")
        self.date_label.set_label(long_date(now.date()))
        self.zone_label.set_label(zone_text(self.zone))
        if now.date() != self.today:  # midnight passed while open
            if self.selected == self.today:
                self.selected = now.date()
            self.today = now.date()
            self.render_calendar()

    # The calendar -----------------------------------------------------------------------------------------------

    def render_calendar(self) -> None:
        """The month in view, today and the selected day marked."""
        first = dt.date(self.year, self.month, 1)
        self.month_label.set_label(first.strftime("%B %Y"))
        self.today_button.set_visible(
            (self.year, self.month) != (self.today.year, self.today.month) or self.selected != self.today
        )
        weekend = {calendar.SATURDAY, calendar.SUNDAY}
        dates = [d for week in month_weeks(self.year, self.month) for d in week]
        for button, day in zip(self.day_buttons, dates, strict=True):
            button.set_label(str(day.day))
            self.days[button] = day
            for name, on in (
                ("other", day.month != self.month),
                ("today", day == self.today),
                ("selected", day == self.selected and day != self.today),
                ("weekend", day.weekday() in weekend),
            ):
                (button.add_css_class if on else button.remove_css_class)(name)

    def shift_month(self, delta: int) -> None:
        """Page the calendar by ``delta`` months."""
        month = self.year * MONTHS_PER_YEAR + self.month - 1 + delta
        self.year, self.month = divmod(month, MONTHS_PER_YEAR)
        self.month += 1
        self.render_calendar()

    def go_today(self) -> None:
        """Back to this month, today selected."""
        self.year, self.month, self.selected = self.today.year, self.today.month, self.today
        self.render_calendar()
        self.manual_sync_date()

    def pick_day(self, button: Gtk.Button) -> None:
        """Select the day of ``button`` (paging to its month when it belongs to another)."""
        day = self.days[button]
        self.selected = day
        if day.month != self.month:
            self.year, self.month = day.year, day.month
        self.render_calendar()
        self.manual_sync_date()

    def _scrolled(self, _controller: Gtk.EventControllerScroll, _dx: float, dy: float) -> bool:
        self.shift_month(1 if dy > 0 else -1)
        return True

    # Time & date ------------------------------------------------------------------------------------------------

    def show_state(self) -> None:
        """Show what timedated reports (or "Checking…" until it has answered)."""
        time.tzset()  # the zone may have changed under us
        state = self.source.state
        if state is None:
            self.auto_switch.set_sensitive(False)
            self.auto_detail.set_label("Checking…")
            self.manual.set_visible(False)
            self.redraw()
            return
        self.updating = True
        self.auto_switch.set_active(state.ntp)
        self.updating = False
        self.auto_switch.set_sensitive(state.can_ntp)
        if not state.can_ntp:
            self.auto_detail.set_label("No time sync service installed")
        elif state.ntp:
            self.auto_detail.set_label("Synced with a time server" if state.synced else "Waiting for a time server…")
        else:
            self.auto_detail.set_label("Off: the time is set by hand below")
        self.zone_detail.set_label(zone_text(state.timezone))
        self.manual.set_visible(not state.ntp)
        self.redraw()

    def show_error(self, message: str) -> None:
        """Show a change's error under the settings (nothing: hide it)."""
        text = timedatectl_error(message) if message else ""
        self.error_label.set_label(text)
        self.error_label.set_visible(bool(text))

    def _done(self, message: str) -> None:
        if self.is_open:
            self.show_error(message)

    def auto_toggled(self, switch: Gtk.Switch, _param: object) -> None:
        """Automatic time switched on or off by the owner."""
        if self.updating:
            return
        if not switch.get_active():
            self.manual_fill_now()
        self.show_error("")
        self.source.set_ntp(on=switch.get_active(), done=self._done)

    def manual_sync_date(self) -> None:
        """The manual date is the selected day."""
        self.manual_date.set_label("Date: " + long_date(self.selected))

    def manual_fill_now(self) -> None:
        """The manual time starts at the current time."""
        now = self.now()
        self.hour_spin.set_value(int(now.strftime("%I")))
        self.minute_spin.set_value(now.minute)
        (self.pm_toggle if now.hour >= NOON else self.am_toggle).set_active(True)

    def set_time(self) -> None:
        """Set the clock to the selected day at the time entered."""
        hour = int(self.hour_spin.get_value()) % NOON + (NOON if self.pm_toggle.get_active() else 0)
        moment = dt.datetime.combine(self.selected, dt.time(hour, int(self.minute_spin.get_value())))
        self.show_error("")
        self.source.set_time(moment.timestamp(), self._done)  # a naive moment is local time, as timedatectl reads it

    # The time zone page -----------------------------------------------------------------------------------------

    def open_zones(self) -> None:
        """Show the time zone list (asking timedated for the zones the first time)."""
        if self.zone_rows:
            self._show_zones()
            return

        def listed(zones: list[str]) -> None:
            if not self.is_open:
                return
            self._fill_zones(zones or sorted(zoneinfo.available_timezones()))
            self._show_zones()

        self.source.zones(listed)

    def _fill_zones(self, zones: list[str]) -> None:
        now = dt.datetime.now(dt.UTC)
        current = self.zone
        for zone in zones:
            abbrev, offset = zone_offset(zone, now)
            row_box = Gtk.Box(spacing=12)
            mark = _label("✓" if zone == current else "", ("mark",))
            mark.set_width_chars(1)
            row_box.append(mark)
            names = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True)
            names.append(_label(zone_city(zone), ("setting-label",)))
            region = zone.rsplit("/", 1)[0].replace("_", " ") if "/" in zone else ""
            names.append(_label(region, ("setting-detail",)))
            row_box.append(names)
            row_box.append(_label(f"{abbrev}  {offset}".strip(), ("setting-detail",), 1.0))
            row = Gtk.ListBoxRow(child=row_box)
            search = f"{zone} {zone_city(zone)} {abbrev} {offset}".lower().replace("_", " ")
            self.zone_rows[row] = (zone, search)
            self.zone_list.append(row)

    def _show_zones(self) -> None:
        self.zone_search.set_text("")
        self.stack.set_visible_child_name("zones")
        current = next((row for row, (zone, _s) in self.zone_rows.items() if zone == self.zone), None)
        if current is not None:
            self.zone_list.select_row(current)
            GLib.idle_add(lambda: current.grab_focus() and False)
        self.zone_search.grab_focus()

    def close_zones(self) -> None:
        """Back to the clock."""
        self.stack.set_visible_child_name("main")
        self.zone_button.grab_focus()

    def choose_zone(self, row: Gtk.ListBoxRow | None) -> None:
        """Use the zone of ``row``."""
        if row is None or row not in self.zone_rows:
            return
        zone = self.zone_rows[row][0]
        self.close_zones()
        self.zone_rows.clear()
        self.zone_list.remove_all()  # rebuilt next time with the new check mark
        self.show_error("")
        self.source.set_timezone(zone, self._done)

    def _zone_visible(self, row: Gtk.ListBoxRow) -> bool:
        entry = self.zone_rows.get(row)
        return entry is not None and self.zone_search.get_text().lower() in entry[1]

    def _first_visible(self) -> Gtk.ListBoxRow | None:
        return next((row for row in self.zone_rows if row.get_child_visible()), None)

    def _selected_or_first(self) -> Gtk.ListBoxRow | None:
        return self.zone_list.get_selected_row() or self._first_visible()

    def _search_changed(self, _entry: Gtk.SearchEntry) -> None:
        self.zone_list.invalidate_filter()
        self.zone_list.select_row(self._first_visible())

    # Keys -------------------------------------------------------------------------------------------------------

    def on_key(self, keyval: int, _state: Gdk.ModifierType) -> bool:
        """Page Up/Down and Home on the calendar; Esc and the arrows on the time zone page."""
        if self.stack.get_visible_child_name() == "zones":
            if keyval == Gdk.KEY_Escape:
                self.close_zones()
                return True
            if keyval in {Gdk.KEY_Down, Gdk.KEY_Up} and self.zone_search.has_focus():
                row = self._selected_or_first()
                if row is not None:
                    row.grab_focus()
                return True
            return False
        if keyval == Gdk.KEY_Page_Up:
            self.shift_month(-1)
        elif keyval == Gdk.KEY_Page_Down:
            self.shift_month(1)
        elif keyval == Gdk.KEY_Home:
            self.go_today()
        else:
            return False
        return True


def _two_digits(spin: Gtk.SpinButton) -> bool:
    spin.set_text(f"{int(spin.get_value()):02d}")
    return True
