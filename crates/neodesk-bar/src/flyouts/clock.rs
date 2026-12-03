//! The clock flyout of the clock item, recreated from desktop-menus' `clock_menu` (`neodesk.bar.flyouts.clock`).
//!
//! A glass digital clock, a month calendar and time & date settings:
//!
//! ```text
//! CLOCK          seven-segment hours and minutes (only lit segments are drawn), seconds, AM/PM and the full date
//! CALENDAR       one month at a time; today is filled in rose gold. The arrow buttons, Page Up/Down or the scroll
//!                wheel change the month, Home or "Today" jumps back. Clicking a day selects it (used by "Set").
//! TIME & DATE    Set time automatically (NTP) on/off, time zone (searchable list), and, while automatic time is off,
//!                set the date (the selected day) and time by hand.
//! ```
//!
//! Changes go to systemd-timedated over D-Bus (timedate.rs), the clock ticks only while the flyout is open, and the
//! state follows timedated's signals as well as the original's 15 s refresh (timedated does not signal sync status).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};

use super::frame::{self, Align, Anchor, Flyout, KeyHandler};
use crate::theming;
use crate::timedate::{self, TimeSource};

/// The flyout's layer namespace.
pub const NAME: &str = "clock-menu";
/// A fixed height, so the flyout never jumps when paging.
const WEEKS_SHOWN: usize = 6;
/// Sync status (timedated does not signal it), as the original refreshed.
const REFRESH: Duration = Duration::from_secs(15);
/// Tick just after the next second starts.
const TICK_SLACK_MS: i64 = 5;
const MONTHS_PER_YEAR: i32 = 12;
/// Single angle quotation marks, as the original's buttons showed them.
const PREVIOUS: &str = "\u{2039}";
const NEXT: &str = "\u{203a}";
/// The original wrote offsets with a real minus sign.
const MINUS: &str = "\u{2212}";
const NOON: i32 = 12;
const DIGIT_W: f64 = 34.0;
const DIGIT_H: f64 = 62.0;
const SEG_T: f64 = 7.5;
/// Seconds.
const SMALL_SCALE: f64 = 0.45;
/// Digital-watch italic.
const SLANT: f64 = 0.07;
/// Light rose → rose gold.
const LIT_TOP: (f64, f64, f64) = (0.99, 0.90, 0.88);
const LIT_BOTTOM: (f64, f64, f64) = (0.80, 0.50, 0.56);
/// #b76e79.
const GLOW: (f64, f64, f64) = (0.72, 0.43, 0.47);
/// (stroke width in segment thicknesses, alpha).
const GLOW_PASSES: [(f64, f64); 3] = [(1.6, 0.06), (1.0, 0.10), (0.5, 0.16)];
const DISPLAY_TOP: f64 = 10.0;
const DISPLAY_PAD: f64 = 20.0;
const ZONE_WIDTH_CHARS: i32 = 1;
const ERROR_WIDTH_CHARS: i32 = 44;
const TRANSITION_MS: u32 = 160;
const CSS: &str = "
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
";

/// What tells the time (the flyout's own clock, or a fixed moment for showing states).
pub type Now = Rc<dyn Fn() -> Option<glib::DateTime>>;

/// A calendar day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day {
    /// Year.
    pub year: i32,
    /// Month, 1-12.
    pub month: i32,
    /// Day of the month.
    pub day: i32,
}

impl Day {
    fn of(moment: &glib::DateTime) -> Self {
        Self { year: moment.year(), month: moment.month(), day: moment.day_of_month() }
    }

    fn at_noon(self) -> Option<glib::DateTime> {
        glib::DateTime::from_utc(self.year, self.month, self.day, NOON, 0, 0.0).ok()
    }

    /// 0 Monday … 6 Sunday (Python's `weekday()`).
    fn weekday(self) -> i32 {
        self.at_noon().map_or(0, |d| d.day_of_week() - 1)
    }

    fn add_days(self, days: i32) -> Self {
        self.at_noon().and_then(|d| d.add_days(days).ok()).map_or(self, |d| Self::of(&d))
    }

    fn format(self, pattern: &str) -> String {
        self.at_noon().and_then(|d| d.format(pattern).ok()).map_or_default(|s| s.to_string())
    }
}

/// The local time zone as C's `localtime` after `tzset` sees it: `TZ`, else /etc/localtime's zone.
fn local_zone_now() -> Option<glib::DateTime> {
    let zone = match std::env::var("TZ") {
        Ok(tz) if !tz.is_empty() => glib::TimeZone::from_identifier(Some(tz.trim_start_matches(':'))),
        _ => glib::TimeZone::from_identifier(Some(&timedate::system_zone())),
    }
    .unwrap_or_else(glib::TimeZone::local);
    glib::DateTime::now(&zone).ok()
}

/// The flyout's own clock.
#[must_use]
pub fn system_now() -> Now {
    Rc::new(local_zone_now)
}

// Text ---------------------------------------------------------------------------------------------------------------

/// The city part of a zone name, for people (`America/Los_Angeles` → "Los Angeles").
#[must_use]
pub fn zone_city(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

/// The abbreviation and UTC offset of a zone (such as PST and UTC-8), at `moment` (default: now).
#[must_use]
pub fn zone_offset(zone: &str, moment: Option<&glib::DateTime>) -> (String, String) {
    let Some(tz) = glib::TimeZone::from_identifier(Some(zone)) else { return (String::new(), String::new()) };
    let now = match moment {
        Some(m) => m.clone(),
        None => match glib::DateTime::now_utc() {
            Ok(now) => now,
            Err(_) => return (String::new(), String::new()),
        },
    };
    let Ok(local) = now.to_timezone(&tz) else { return (String::new(), String::new()) };
    let minutes = local.utc_offset().as_seconds().div_euclid(60);
    let sign = if minutes >= 0 { "+" } else { MINUS };
    let (hours, mins) = (minutes.abs() / 60, minutes.abs() % 60);
    let offset = if minutes == 0 {
        "UTC".to_owned()
    } else {
        format!("UTC{sign}{hours}{}", if mins != 0 { format!(":{mins:02}") } else { String::new() })
    };
    let abbrev = local.timezone_abbreviation().to_string();
    let bare = abbrev.trim_start_matches(['+', '-']);
    let numeric = !bare.is_empty() && bare.chars().all(|c| c.is_ascii_digit());
    (if numeric { String::new() } else { abbrev }, offset)
}

/// The zone as the flyout shows it: city, abbreviation and offset (no abbreviation where the zone has none).
#[must_use]
pub fn zone_text(zone: &str) -> String {
    let (abbrev, offset) = zone_offset(zone, None);
    format!("{} · {}{offset}", zone_city(zone), if abbrev.is_empty() { String::new() } else { format!("{abbrev}, ") })
}

/// Six weeks of dates covering the month, from Sunday (a fixed height, so the flyout never jumps when paging).
#[must_use]
pub fn month_weeks(year: i32, month: i32) -> Vec<Vec<Day>> {
    let first = Day { year, month, day: 1 };
    let back = (first.weekday() + 1) % 7; // days since the Sunday that starts its week
    let mut start = first.add_days(-back);
    let mut weeks: Vec<Vec<Day>> = Vec::new();
    // calendar.monthdatescalendar: every week that has a day of the month, then weeks after them up to six
    while (start.year, start.month) <= (year, month) || weeks.len() < WEEKS_SHOWN {
        let week: Vec<Day> = (0..7).map(|i| start.add_days(i)).collect();
        start = week[6].add_days(1);
        weeks.push(week);
    }
    weeks
}

/// Two-letter weekday names, from Sunday, in the locale's words.
#[must_use]
pub fn weekday_names() -> Vec<String> {
    // 2001-01-07 was a Sunday
    (0..7).map(|i| Day { year: 2001, month: 1, day: 7 + i }.format("%a").chars().take(2).collect()).collect()
}

fn strip_zero(text: &str) -> &str {
    text.trim_start_matches('0')
}

/// Hour (no leading zero, right-aligned), minutes, seconds and AM/PM.
#[must_use]
pub fn clock_text(now: &glib::DateTime) -> (String, String, String, String) {
    let format = |pattern: &str| now.format(pattern).map_or_default(|s| s.to_string());
    let hour = format("%I");
    (format!("{:>2}", strip_zero(&hour)), format("%M"), format("%S"), format("%p"))
}

/// The date written out, as Friday, November 20, 2026.
#[must_use]
pub fn long_date(day: Day) -> String {
    format!("{}{}{}", day.format("%A, %B "), day.day, day.format(", %Y"))
}

/// An error as the original showed it: timedatectl's message without "Failed to ", capitalised (as Python's
/// `capitalize`: the rest in lower case).
#[must_use]
pub fn timedatectl_error(message: &str) -> String {
    let trimmed = message.trim();
    let text = trimmed.strip_prefix("Failed to ").unwrap_or(trimmed);
    let mut chars = text.chars();
    match chars.next() {
        None => "That did not work".to_owned(),
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
    }
}

// Seven-segment drawing ----------------------------------------------------------------------------------------------

type Point = (f64, f64);

/// Which segments light up for each digit (a top, b top right, c bottom right, d bottom, e bottom left, f top left,
/// g middle).
fn segments(digit: char) -> &'static str {
    match digit {
        '0' => "abcdef",
        '1' => "bc",
        '2' => "abged",
        '3' => "abgcd",
        '4' => "fgbc",
        '5' => "afgcd",
        '6' => "afgedc",
        '7' => "abc",
        '8' => "abcdefg",
        '9' => "abcdfg",
        _ => "",
    }
}

/// Polygon points for each segment of a digit `w` wide and `h` high with stroke thickness `t`.
#[must_use]
pub fn segment_paths(w: f64, h: f64, t: f64, gap: f64) -> HashMap<char, Vec<Point>> {
    let half = t / 2.0;
    let horizontal = |y: f64| {
        let (x0, x1) = (half + gap, w - half - gap);
        vec![
            (x0, y),
            (x0 + half, y - half),
            (x1 - half, y - half),
            (x1, y),
            (x1 - half, y + half),
            (x0 + half, y + half),
        ]
    };
    let vertical = |x: f64, y0: f64, y1: f64| {
        let (y0, y1) = (y0 + gap, y1 - gap);
        vec![
            (x, y0),
            (x + half, y0 + half),
            (x + half, y1 - half),
            (x, y1),
            (x - half, y1 - half),
            (x - half, y0 + half),
        ]
    };
    let mid = h / 2.0;
    HashMap::from([
        ('a', horizontal(half)),
        ('g', horizontal(mid)),
        ('d', horizontal(h - half)),
        ('f', vertical(half, half, mid)),
        ('b', vertical(w - half, half, mid)),
        ('e', vertical(half, mid, h - half)),
        ('c', vertical(w - half, mid, h - half)),
    ])
}

fn trace(cr: &cairo::Context, points: &[Point]) {
    if let Some((x, y)) = points.first() {
        cr.move_to(*x, *y);
    }
    for (x, y) in &points[1..] {
        cr.line_to(*x, *y);
    }
    cr.close_path();
}

/// One digit, its lit segments glowing and filled with the rose gold gradient.
fn draw_digit(cr: &cairo::Context, digit: char, w: f64, h: f64, t: f64) {
    let paths = segment_paths(w, h, t, (t * 0.14).max(0.8));
    let lit = segments(digit);
    for (width, alpha) in GLOW_PASSES {
        // soft glow around lit segments
        for name in lit.chars() {
            trace(cr, &paths[&name]);
        }
        cr.set_source_rgba(GLOW.0, GLOW.1, GLOW.2, alpha);
        cr.set_line_width(t * width);
        cr.set_line_join(cairo::LineJoin::Round);
        let _ = cr.stroke();
    }
    let gradient = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    gradient.add_color_stop_rgb(0.0, LIT_TOP.0, LIT_TOP.1, LIT_TOP.2);
    gradient.add_color_stop_rgb(1.0, LIT_BOTTOM.0, LIT_BOTTOM.1, LIT_BOTTOM.2);
    for name in lit.chars() {
        trace(cr, &paths[&name]);
    }
    let _ = cr.set_source(&gradient);
    let _ = cr.fill();
}

/// The two dots between hours and minutes.
fn draw_colon(cr: &cairo::Context, x: f64, h: f64, t: f64) {
    for y in [h * 0.32, h * 0.70] {
        cr.rectangle(x - t / 2.0, y - t / 2.0, t, t);
    }
    cr.set_source_rgb(LIT_BOTTOM.0, LIT_BOTTOM.1, LIT_BOTTOM.2);
    let _ = cr.fill();
}

/// A glyph of the display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Glyph {
    /// A big digit of the hour.
    Hour(char, f64),
    /// The colon.
    Colon(f64),
    /// A big digit of the minutes (its index).
    Minute(usize, f64),
    /// A small digit of the seconds (its index).
    Second(usize, f64),
}

/// The x position of each glyph and the total width, for the hour shown (a blank leading digit takes no room).
#[must_use]
pub fn glyph_layout(hour: &str) -> (Vec<Glyph>, f64) {
    let space = DIGIT_W * 0.28;
    let small_w = DIGIT_W * SMALL_SCALE * 1.1;
    let mut x = 0.0;
    let mut glyphs = Vec::new();
    for ch in hour.trim().chars() {
        glyphs.push(Glyph::Hour(ch, x));
        x += DIGIT_W + space;
    }
    glyphs.push(Glyph::Colon(x + space * 0.4));
    x += space * 1.8;
    for index in 0..2 {
        glyphs.push(Glyph::Minute(index, x));
        x += DIGIT_W + space;
    }
    x += space * 0.6;
    for index in 0..2 {
        glyphs.push(Glyph::Second(index, x));
        x += small_w + space * 0.6;
    }
    (glyphs, x - space * 0.6)
}

/// H:MM or HH:MM in big digits, then small seconds aligned to the bottom; slanted like a digital watch and centred
/// in `width`.
pub fn draw_display(cr: &cairo::Context, width: f64, hour: &str, minute: &str, second: &str) {
    let (glyphs, content) = glyph_layout(hour);
    let (small_w, small_h) = (DIGIT_W * SMALL_SCALE * 1.1, DIGIT_H * SMALL_SCALE);
    cr.translate((width - content - SLANT * DIGIT_H) / 2.0 + SLANT * DIGIT_H, DISPLAY_TOP);
    cr.transform(cairo::Matrix::new(1.0, 0.0, -SLANT, 1.0, 0.0, 0.0));
    let nth = |text: &str, index: usize| text.chars().nth(index).unwrap_or(' ');
    for glyph in glyphs {
        let _ = cr.save();
        match glyph {
            Glyph::Colon(x) => draw_colon(cr, x, DIGIT_H, SEG_T * 0.95),
            Glyph::Hour(ch, x) => {
                cr.translate(x, 0.0);
                draw_digit(cr, ch, DIGIT_W, DIGIT_H, SEG_T);
            }
            Glyph::Minute(index, x) => {
                cr.translate(x, 0.0);
                draw_digit(cr, nth(minute, index), DIGIT_W, DIGIT_H, SEG_T);
            }
            Glyph::Second(index, x) => {
                cr.translate(x, DIGIT_H - small_h);
                draw_digit(cr, nth(second, index), small_w, small_h, SEG_T * 0.55);
            }
        }
        let _ = cr.restore();
    }
}

/// Room for the widest time (two-digit hour) plus the glow and slant.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
pub fn display_size() -> (i32, i32) {
    ((glyph_layout("12").1 + SLANT * DIGIT_H + DISPLAY_PAD) as i32, (DIGIT_H + DISPLAY_PAD) as i32)
}

fn text_label(text: &str, css: &[&str], xalign: f32) -> gtk4::Label {
    let widget = gtk4::Label::builder().label(text).xalign(xalign).build();
    for name in css {
        widget.add_css_class(name);
    }
    widget
}

/// The clock's own look, after the frame's (as the original appended it to the shared CSS), in the bar's theme.
fn install_css(display: &gdk::Display) {
    frame::install_css(display);
    theming::install(display, "clock", CSS, theming::APPLICATION);
}

// The flyout ---------------------------------------------------------------------------------------------------------

struct Widgets {
    panel: gtk4::Box,
    stack: gtk4::Stack,
    display: gtk4::DrawingArea,
    am: gtk4::Label,
    pm: gtk4::Label,
    date_label: gtk4::Label,
    zone_label: gtk4::Label,
    month_label: gtk4::Label,
    today_button: gtk4::Button,
    day_buttons: Vec<gtk4::Button>,
    auto_switch: gtk4::Switch,
    auto_detail: gtk4::Label,
    zone_button: gtk4::Button,
    zone_detail: gtk4::Label,
    manual: gtk4::Box,
    manual_date: gtk4::Label,
    hour_spin: gtk4::SpinButton,
    minute_spin: gtk4::SpinButton,
    am_toggle: gtk4::ToggleButton,
    pm_toggle: gtk4::ToggleButton,
    set_button: gtk4::Button,
    error_label: gtk4::Label,
    zone_search: gtk4::SearchEntry,
    zone_list: gtk4::ListBox,
    back_button: gtk4::Button,
    prev_button: gtk4::Button,
    next_button: gtk4::Button,
    settings_button: gtk4::Button,
}

struct Inner {
    source: Rc<dyn TimeSource>,
    now: Now,
    flyout: Flyout,
    year: Cell<i32>,
    month: Cell<i32>,
    selected: Cell<Day>,
    today: Cell<Day>,
    /// Set while the switch is moved to match timedated (not a change of the owner's).
    updating: Cell<bool>,
    tick: RefCell<Option<glib::SourceId>>,
    shown: RefCell<(String, String, String, String)>,
    /// The day each calendar button shows, in the buttons' order.
    days: RefCell<Vec<Day>>,
    zone_rows: RefCell<Vec<(gtk4::ListBoxRow, String, String)>>,
    listener: Cell<Option<u64>>,
    widgets: Widgets,
}

/// The clock flyout, following timedated while it is open.
#[derive(Clone)]
pub struct ClockFlyout(Rc<Inner>);

impl ClockFlyout {
    /// The flyout for `source`'s time and date, hanging from `anchor`; `now` tells the time.
    #[must_use]
    pub fn new(source: Rc<dyn TimeSource>, anchor: Option<Anchor>, now: Now) -> Self {
        let moment = now();
        let today = moment.as_ref().map_or(Day { year: 1970, month: 1, day: 1 }, Day::of);
        let widgets = build_widgets();
        let flyout = Self(Rc::new(Inner {
            source,
            flyout: Flyout::new(NAME, anchor, Align::Center, false),
            year: Cell::new(today.year),
            month: Cell::new(today.month),
            selected: Cell::new(today),
            today: Cell::new(today),
            updating: Cell::new(false),
            tick: RefCell::new(None),
            shown: RefCell::new(moment.as_ref().map_or_default(clock_text)),
            days: RefCell::new(Vec::new()),
            zone_rows: RefCell::new(Vec::new()),
            listener: Cell::new(None),
            widgets,
            now,
        }));
        flyout.wire();
        let weak = Rc::downgrade(&flyout.0);
        flyout.0.flyout.on_close(Rc::new(move |_action| {
            if let Some(inner) = weak.upgrade() {
                ClockFlyout(inner).closed();
            }
        }));
        flyout
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&ClockFlyout)) {
        if let Some(inner) = weak.upgrade() {
            run(&ClockFlyout(inner));
        }
    }

    fn wire(&self) {
        let w = &self.0.widgets;
        let weak = self.weak();
        w.display.set_draw_func(move |_area, cr, width, _height| {
            if let Some(inner) = weak.upgrade() {
                let shown = inner.shown.borrow().clone();
                draw_display(cr, f64::from(width), &shown.0, &shown.1, &shown.2);
            }
        });
        for button in &w.day_buttons {
            let weak = self.weak();
            button.connect_clicked(move |button| Self::with(&weak, |f| f.pick_day(button)));
        }
        let weak = self.weak();
        w.prev_button.connect_clicked(move |_| Self::with(&weak, |f| f.shift_month(-1)));
        let weak = self.weak();
        w.next_button.connect_clicked(move |_| Self::with(&weak, |f| f.shift_month(1)));
        let weak = self.weak();
        w.today_button.connect_clicked(move |_| Self::with(&weak, ClockFlyout::go_today));
        let scroll = gtk4::EventControllerScroll::new(
            gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE,
        );
        let weak = self.weak();
        scroll.connect_scroll(move |_, _dx, dy| {
            Self::with(&weak, |f| f.shift_month(if dy > 0.0 { 1 } else { -1 }));
            glib::Propagation::Stop
        });
        if let Some(calendar) = w.day_buttons.first().and_then(WidgetExt::parent).and_then(|grid| grid.parent()) {
            calendar.add_controller(scroll);
        }
        let weak = self.weak();
        w.auto_switch.connect_active_notify(move |switch| Self::with(&weak, |f| f.auto_toggled(switch)));
        let weak = self.weak();
        w.zone_button.connect_clicked(move |_| Self::with(&weak, ClockFlyout::open_zones));
        let weak = self.weak();
        w.set_button.connect_clicked(move |_| Self::with(&weak, ClockFlyout::set_time));
        let weak = self.weak();
        w.zone_list
            .set_filter_func(move |row| weak.upgrade().is_some_and(|inner| ClockFlyout(inner).zone_visible(row)));
        let weak = self.weak();
        w.zone_search.connect_search_changed(move |_| Self::with(&weak, ClockFlyout::search_changed));
        let weak = self.weak();
        w.zone_search.connect_activate(move |_| Self::with(&weak, |f| f.choose_zone(f.selected_or_first())));
        let weak = self.weak();
        w.zone_list.connect_row_activated(move |_, row| Self::with(&weak, |f| f.choose_zone(Some(row.clone()))));
        let weak = self.weak();
        w.back_button.connect_clicked(move |_| Self::with(&weak, ClockFlyout::close_zones));
        let weak = self.weak();
        w.settings_button.connect_clicked(move |_| {
            Self::with(&weak, ClockFlyout::close);
            frame::open_settings("datetime");
        });
    }

    /// Whether the flyout is on screen.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.0.flyout.is_open()
    }

    /// The window side of the flyout.
    #[must_use]
    pub fn flyout(&self) -> &Flyout {
        &self.0.flyout
    }

    /// Whether it still follows timedated and ticks.
    #[must_use]
    pub fn following(&self) -> bool {
        self.0.listener.get().is_some_and(|k| self.0.source.listeners().contains(k)) || self.0.tick.borrow().is_some()
    }

    /// The time zone: timedated's once it has answered, /etc/localtime's until then.
    #[must_use]
    pub fn zone(&self) -> String {
        self.0.source.state().map_or_else(timedate::system_zone, |s| s.timezone)
    }

    /// Show it, with the state already known; ask timedated for the current state and follow it.
    pub fn open(&self) {
        let display = self.0.flyout.anchor().map(|a| a.monitor.display()).or_else(gdk::Display::default);
        if let Some(display) = display {
            install_css(&display);
        }
        self.render_calendar();
        self.manual_sync_date();
        self.manual_fill_now();
        self.show_state();
        let weak = self.weak();
        let key = self.0.source.listeners().add(Rc::new(move || Self::with(&weak, ClockFlyout::show_state)));
        self.0.listener.set(Some(key));
        self.0.source.refresh();
        self.tick();
        let source = Rc::clone(&self.0.source);
        self.0.flyout.every(REFRESH, Rc::new(move || source.refresh()));
        let weak = self.weak();
        let on_key: KeyHandler =
            Rc::new(move |keyval, _state| weak.upgrade().is_some_and(|inner| ClockFlyout(inner).on_key(keyval)));
        self.0.flyout.open(self.0.widgets.panel.upcast_ref(), Some(on_key), None, None);
    }

    /// Take it away.
    pub fn close(&self) {
        self.0.flyout.close(None);
    }

    fn closed(&self) {
        if let Some(key) = self.0.listener.take() {
            self.0.source.listeners().remove(key);
        }
        if let Some(source) = self.0.tick.borrow_mut().take() {
            source.remove();
        }
    }

    // The clock ---------------------------------------------------------------------------------------------------

    fn tick(&self) {
        self.redraw();
        let micro = (self.0.now)().map_or(0, |now| i64::from(now.microsecond()));
        let wait = 1000 - micro / 1000 + TICK_SLACK_MS;
        let weak = self.weak();
        let source =
            glib::timeout_add_local_once(Duration::from_millis(u64::try_from(wait).unwrap_or(1000)), move || {
                Self::with(&weak, |f| {
                    f.0.tick.borrow_mut().take();
                    f.tick();
                });
            });
        self.0.tick.replace(Some(source));
    }

    /// The clock, date and zone as they are now (and the calendar when midnight passed while open).
    fn redraw(&self) {
        let w = &self.0.widgets;
        let Some(now) = (self.0.now)() else { return };
        self.0.shown.replace(clock_text(&now));
        w.display.queue_draw();
        let afternoon = now.hour() >= NOON;
        if afternoon {
            w.am.remove_css_class("on");
            w.pm.add_css_class("on");
        } else {
            w.am.add_css_class("on");
            w.pm.remove_css_class("on");
        }
        let today = Day::of(&now);
        w.date_label.set_label(&long_date(today));
        w.zone_label.set_label(&zone_text(&self.zone()));
        if today != self.0.today.get() {
            // midnight passed while open
            if self.0.selected.get() == self.0.today.get() {
                self.0.selected.set(today);
            }
            self.0.today.set(today);
            self.render_calendar();
        }
    }

    // The calendar ------------------------------------------------------------------------------------------------

    /// The month in view, today and the selected day marked.
    fn render_calendar(&self) {
        let w = &self.0.widgets;
        let (year, month, today, selected) =
            (self.0.year.get(), self.0.month.get(), self.0.today.get(), self.0.selected.get());
        w.month_label.set_label(&Day { year, month, day: 1 }.format("%B %Y"));
        w.today_button.set_visible((year, month) != (today.year, today.month) || selected != today);
        let dates: Vec<Day> = month_weeks(year, month).into_iter().flatten().collect();
        self.0.days.replace(dates.clone());
        for (button, day) in w.day_buttons.iter().zip(dates) {
            button.set_label(&day.day.to_string());
            for (name, on) in [
                ("other", day.month != month),
                ("today", day == today),
                ("selected", day == selected && day != today),
                ("weekend", matches!(day.weekday(), 5 | 6)),
            ] {
                if on {
                    button.add_css_class(name);
                } else {
                    button.remove_css_class(name);
                }
            }
        }
    }

    /// Page the calendar by `delta` months.
    pub fn shift_month(&self, delta: i32) {
        let month = self.0.year.get() * MONTHS_PER_YEAR + self.0.month.get() - 1 + delta;
        self.0.year.set(month.div_euclid(MONTHS_PER_YEAR));
        self.0.month.set(month.rem_euclid(MONTHS_PER_YEAR) + 1);
        self.render_calendar();
    }

    /// Back to this month, today selected.
    pub fn go_today(&self) {
        let today = self.0.today.get();
        self.0.year.set(today.year);
        self.0.month.set(today.month);
        self.0.selected.set(today);
        self.render_calendar();
        self.manual_sync_date();
    }

    fn pick_day(&self, button: &gtk4::Button) {
        let index = self.0.widgets.day_buttons.iter().position(|b| b == button);
        let Some(picked) = index.and_then(|i| self.0.days.borrow().get(i).copied()) else { return };
        self.0.selected.set(picked);
        if picked.month != self.0.month.get() {
            self.0.year.set(picked.year);
            self.0.month.set(picked.month);
        }
        self.render_calendar();
        self.manual_sync_date();
    }

    // Time & date -------------------------------------------------------------------------------------------------

    /// Show what timedated reports (or "Checking…" until it has answered).
    fn show_state(&self) {
        let w = &self.0.widgets;
        let state = self.0.source.state();
        let Some(state) = state else {
            w.auto_switch.set_sensitive(false);
            w.auto_detail.set_label("Checking…");
            w.manual.set_visible(false);
            self.redraw();
            return;
        };
        self.0.updating.set(true);
        w.auto_switch.set_active(state.ntp);
        self.0.updating.set(false);
        w.auto_switch.set_sensitive(state.can_ntp);
        let detail = if !state.can_ntp {
            "No time sync service installed"
        } else if state.ntp {
            if state.synced { "Synced with a time server" } else { "Waiting for a time server…" }
        } else {
            "Off: the time is set by hand below"
        };
        w.auto_detail.set_label(detail);
        w.zone_detail.set_label(&zone_text(&state.timezone));
        w.manual.set_visible(!state.ntp);
        self.redraw();
    }

    /// Show a change's error under the settings (nothing: hide it).
    fn show_error(&self, message: &str) {
        let text = if message.is_empty() { String::new() } else { timedatectl_error(message) };
        self.0.widgets.error_label.set_label(&text);
        self.0.widgets.error_label.set_visible(!text.is_empty());
    }

    fn done(&self) -> timedate::Done {
        let weak = self.weak();
        Box::new(move |message| {
            Self::with(&weak, |f| {
                if f.is_open() {
                    f.show_error(&message);
                }
            });
        })
    }

    fn auto_toggled(&self, switch: &gtk4::Switch) {
        if self.0.updating.get() {
            return;
        }
        if !switch.is_active() {
            self.manual_fill_now();
        }
        self.show_error("");
        self.0.source.set_ntp(switch.is_active(), self.done());
    }

    fn manual_sync_date(&self) {
        self.0.widgets.manual_date.set_label(&format!("Date: {}", long_date(self.0.selected.get())));
    }

    fn manual_fill_now(&self) {
        let w = &self.0.widgets;
        let Some(now) = (self.0.now)() else { return };
        let hour: f64 = now.format("%I").ok().and_then(|h| h.parse().ok()).unwrap_or(12.0);
        w.hour_spin.set_value(hour);
        w.minute_spin.set_value(f64::from(now.minute()));
        if now.hour() >= NOON { w.pm_toggle.set_active(true) } else { w.am_toggle.set_active(true) }
    }

    /// Set the clock to the selected day at the time entered.
    #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
    fn set_time(&self) {
        let w = &self.0.widgets;
        let hour = (w.hour_spin.value() as i32).rem_euclid(NOON) + if w.pm_toggle.is_active() { NOON } else { 0 };
        let day = self.0.selected.get();
        let Some(zone) = local_zone_now().map(|now| now.timezone()) else { return };
        // a naive moment is local time, as timedatectl reads it
        let moment = glib::DateTime::new(&zone, day.year, day.month, day.day, hour, w.minute_spin.value() as i32, 0.0);
        self.show_error("");
        if let Ok(moment) = moment {
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            self.0.source.set_time(moment.to_unix() as f64, self.done());
        }
    }

    // The time zone page ------------------------------------------------------------------------------------------

    fn open_zones(&self) {
        if !self.0.zone_rows.borrow().is_empty() {
            self.show_zones();
            return;
        }
        let weak = self.weak();
        self.0.source.zones(Box::new(move |zones| {
            Self::with(&weak, |f| {
                if !f.is_open() {
                    return;
                }
                let zones = if zones.is_empty() { available_zones() } else { zones };
                f.fill_zones(&zones);
                f.show_zones();
            });
        }));
    }

    fn fill_zones(&self, zones: &[String]) {
        let now = glib::DateTime::now_utc().ok();
        let current = self.zone();
        for zone in zones {
            let (abbrev, offset) = zone_offset(zone, now.as_ref());
            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            let mark = text_label(if *zone == current { "✓" } else { "" }, &["mark"], 0.0);
            mark.set_width_chars(ZONE_WIDTH_CHARS);
            row_box.append(&mark);
            let names = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).hexpand(true).build();
            names.append(&text_label(&zone_city(zone), &["setting-label"], 0.0));
            let region = zone.rsplit_once('/').map_or_default(|(r, _)| r.replace('_', " "));
            names.append(&text_label(&region, &["setting-detail"], 0.0));
            row_box.append(&names);
            row_box.append(&text_label(format!("{abbrev}  {offset}").trim(), &["setting-detail"], 1.0));
            let row = gtk4::ListBoxRow::builder().child(&row_box).build();
            let search = format!("{zone} {} {abbrev} {offset}", zone_city(zone)).to_lowercase().replace('_', " ");
            self.0.zone_rows.borrow_mut().push((row.clone(), zone.clone(), search));
            self.0.widgets.zone_list.append(&row);
        }
    }

    fn show_zones(&self) {
        let w = &self.0.widgets;
        w.zone_search.set_text("");
        w.stack.set_visible_child_name("zones");
        let zone = self.zone();
        let current = self.0.zone_rows.borrow().iter().find(|(_, z, _)| *z == zone).map(|(r, _, _)| r.clone());
        if let Some(current) = current {
            w.zone_list.select_row(Some(&current));
            glib::idle_add_local_once(move || {
                current.grab_focus();
            });
        }
        w.zone_search.grab_focus();
    }

    fn close_zones(&self) {
        self.0.widgets.stack.set_visible_child_name("main");
        self.0.widgets.zone_button.grab_focus();
    }

    fn choose_zone(&self, row: Option<gtk4::ListBoxRow>) {
        let Some(row) = row else { return };
        let zone = self.0.zone_rows.borrow().iter().find(|(r, _, _)| *r == row).map(|(_, z, _)| z.clone());
        let Some(zone) = zone else { return };
        self.close_zones();
        self.0.zone_rows.borrow_mut().clear();
        self.0.widgets.zone_list.remove_all(); // rebuilt next time with the new check mark
        self.show_error("");
        self.0.source.set_timezone(&zone, self.done());
    }

    fn zone_visible(&self, row: &gtk4::ListBoxRow) -> bool {
        let query = self.0.widgets.zone_search.text().to_lowercase();
        self.0
            .zone_rows
            .borrow()
            .iter()
            .find(|(r, _, _)| r == row)
            .is_some_and(|(_, _, search)| search.contains(&query))
    }

    fn first_visible(&self) -> Option<gtk4::ListBoxRow> {
        self.0.zone_rows.borrow().iter().map(|(r, _, _)| r.clone()).find(WidgetExt::is_child_visible)
    }

    fn selected_or_first(&self) -> Option<gtk4::ListBoxRow> {
        self.0.widgets.zone_list.selected_row().or_else(|| self.first_visible())
    }

    fn search_changed(&self) {
        self.0.widgets.zone_list.invalidate_filter();
        self.0.widgets.zone_list.select_row(self.first_visible().as_ref());
    }

    // Keys --------------------------------------------------------------------------------------------------------

    /// Page Up/Down and Home on the calendar; Esc and the arrows on the time zone page.
    fn on_key(&self, keyval: gdk::Key) -> bool {
        let w = &self.0.widgets;
        if w.stack.visible_child_name().as_deref() == Some("zones") {
            if keyval == gdk::Key::Escape {
                self.close_zones();
                return true;
            }
            if matches!(keyval, gdk::Key::Down | gdk::Key::Up) && w.zone_search.has_focus() {
                if let Some(row) = self.selected_or_first() {
                    row.grab_focus();
                }
                return true;
            }
            return false;
        }
        match keyval {
            gdk::Key::Page_Up => self.shift_month(-1),
            gdk::Key::Page_Down => self.shift_month(1),
            gdk::Key::Home => self.go_today(),
            _ => return false,
        }
        true
    }

    /// The stack's visible page ("main" or "zones").
    #[must_use]
    pub fn page(&self) -> String {
        self.0.widgets.stack.visible_child_name().map_or_default(|s| s.to_string())
    }

    /// Click a button of the flyout by its label (for showing fixed states: "Today", "Change…", "›").
    pub fn click(&self, label: &str) {
        let w = &self.0.widgets;
        let buttons = [&w.today_button, &w.zone_button, &w.prev_button, &w.next_button, &w.set_button, &w.back_button];
        if let Some(button) = buttons.into_iter().find(|b| b.label().as_deref() == Some(label)) {
            button.emit_clicked();
        }
    }

    /// Turn automatic time off as a click on its switch does (for showing fixed states).
    pub fn switch_off(&self) {
        self.0.widgets.auto_switch.set_active(false);
    }
}

/// The time zones Python's zoneinfo knows, when timedated lists none (every zone file under /usr/share/zoneinfo).
fn available_zones() -> Vec<String> {
    let root = std::path::Path::new("/usr/share/zoneinfo");
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(relative) = path.strip_prefix(root) {
                let name = relative.to_string_lossy().into_owned();
                let is_zone = std::fs::read(&path).is_ok_and(|bytes| bytes.starts_with(b"TZif"));
                if is_zone && !name.starts_with("posix/") && !name.starts_with("right/") && name != "localtime" {
                    found.push(name);
                }
            }
        }
    }
    found.sort();
    found
}

struct Face {
    display: gtk4::DrawingArea,
    am: gtk4::Label,
    pm: gtk4::Label,
    date_label: gtk4::Label,
    zone_label: gtk4::Label,
}

/// The glass face: the display, AM/PM, the date and the zone.
fn build_face(page: &gtk4::Box) -> Face {
    let face = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    face.add_css_class("face");
    let top = gtk4::Box::builder().spacing(8).halign(gtk4::Align::Center).build();
    let display = gtk4::DrawingArea::new();
    let (width, height) = display_size();
    display.set_content_width(width);
    display.set_content_height(height);
    let (am, pm) = (text_label("AM", &["ampm"], 0.0), text_label("PM", &["ampm"], 0.0));
    let ampm =
        gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(6).valign(gtk4::Align::Center).build();
    ampm.append(&am);
    ampm.append(&pm);
    top.append(&display);
    top.append(&ampm);
    face.append(&top);
    let date_label = text_label("", &["date"], 0.5);
    let zone_label = text_label("", &["zone"], 0.5);
    face.append(&date_label);
    face.append(&zone_label);
    page.append(&face);
    Face { display, am, pm, date_label, zone_label }
}

struct Calendar {
    month_label: gtk4::Label,
    today_button: gtk4::Button,
    prev_button: gtk4::Button,
    next_button: gtk4::Button,
    day_buttons: Vec<gtk4::Button>,
}

/// The month with its navigation and six weeks of day buttons.
fn build_calendar(page: &gtk4::Box) -> Calendar {
    let cal = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    cal.set_margin_top(12);
    let nav = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let (prev_button, next_button) = (gtk4::Button::with_label(PREVIOUS), gtk4::Button::with_label(NEXT));
    let today_button = gtk4::Button::with_label("Today");
    for button in [&prev_button, &next_button, &today_button] {
        button.add_css_class("flat-button");
    }
    today_button.add_css_class("today-button");
    let month_label = text_label("", &["month"], 0.0);
    month_label.set_hexpand(true);
    month_label.set_margin_start(4);
    nav.append(&month_label);
    nav.append(&today_button);
    nav.append(&prev_button);
    nav.append(&next_button);
    cal.append(&nav);
    let grid = gtk4::Grid::builder().column_spacing(2).row_spacing(2).column_homogeneous(true).build();
    grid.set_margin_top(4);
    for (col, name) in (0..).zip(weekday_names()) {
        grid.attach(&text_label(&name, &["weekday"], 0.5), col, 0, 1, 1);
    }
    let mut day_buttons = Vec::new();
    for row in (1..).take(WEEKS_SHOWN) {
        for col in 0..7 {
            let button = gtk4::Button::new();
            button.add_css_class("day");
            grid.attach(&button, col, row, 1, 1);
            day_buttons.push(button);
        }
    }
    cal.append(&grid);
    page.append(&cal);
    Calendar { month_label, today_button, prev_button, next_button, day_buttons }
}

struct Settings {
    auto_switch: gtk4::Switch,
    auto_detail: gtk4::Label,
    zone_button: gtk4::Button,
    zone_detail: gtk4::Label,
    manual: gtk4::Box,
    manual_date: gtk4::Label,
    hour_spin: gtk4::SpinButton,
    minute_spin: gtk4::SpinButton,
    am_toggle: gtk4::ToggleButton,
    pm_toggle: gtk4::ToggleButton,
    set_button: gtk4::Button,
    error_label: gtk4::Label,
}

/// One setting: its title and detail, and its control at the end.
fn setting_row(settings: &gtk4::Box, title: &str, widget: &gtk4::Widget) -> gtk4::Label {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.add_css_class("setting");
    let text =
        gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).hexpand(true).valign(gtk4::Align::Center).build();
    let detail = text_label("", &["setting-detail"], 0.0);
    text.append(&text_label(title, &["setting-label"], 0.0));
    text.append(&detail);
    row.append(&text);
    widget.set_valign(gtk4::Align::Center);
    row.append(widget);
    settings.append(&row);
    detail
}

/// The manual time: hour, minutes, AM/PM and Set.
fn build_time_row(
    manual: &gtk4::Box,
) -> (gtk4::SpinButton, gtk4::SpinButton, gtk4::ToggleButton, gtk4::ToggleButton, gtk4::Button) {
    let time_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hour_spin = gtk4::SpinButton::with_range(1.0, 12.0, 1.0);
    let minute_spin = gtk4::SpinButton::with_range(0.0, 59.0, 1.0);
    minute_spin.connect_output(|spin| {
        #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
        spin.set_text(&format!("{:02}", spin.value() as i64));
        glib::Propagation::Stop
    });
    for spin in [&hour_spin, &minute_spin] {
        spin.set_wrap(true);
        spin.set_numeric(true);
        spin.set_width_chars(2);
    }
    let (am_toggle, pm_toggle) = (gtk4::ToggleButton::with_label("AM"), gtk4::ToggleButton::with_label("PM"));
    pm_toggle.set_group(Some(&am_toggle));
    let set_button = gtk4::Button::with_label("Set");
    am_toggle.add_css_class("pill");
    pm_toggle.add_css_class("pill");
    set_button.add_css_class("pill");
    set_button.add_css_class("primary");
    time_row.append(&hour_spin);
    time_row.append(&text_label(":", &["setting-label"], 0.0));
    time_row.append(&minute_spin);
    time_row.append(&am_toggle);
    time_row.append(&pm_toggle);
    time_row.append(&gtk4::Box::builder().hexpand(true).build());
    time_row.append(&set_button);
    manual.append(&time_row);
    (hour_spin, minute_spin, am_toggle, pm_toggle, set_button)
}

/// TIME & DATE: automatic time, the time zone, the manual time and the error line.
fn build_settings(page: &gtk4::Box) -> Settings {
    let settings = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    settings.append(&text_label("TIME & DATE", &["section"], 0.0));
    let auto_switch = gtk4::Switch::new();
    let auto_detail = setting_row(&settings, "Set time automatically", auto_switch.upcast_ref());
    let zone_button = gtk4::Button::with_label("Change…");
    zone_button.add_css_class("pill");
    let zone_detail = setting_row(&settings, "Time zone", zone_button.upcast_ref());
    let manual = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    manual.add_css_class("setting");
    let manual_date = text_label("", &["setting-label"], 0.0);
    manual.append(&manual_date);
    manual.append(&text_label("Pick the day on the calendar, then the time", &["setting-detail"], 0.0));
    let (hour_spin, minute_spin, am_toggle, pm_toggle, set_button) = build_time_row(&manual);
    settings.append(&manual);
    let error_label = text_label("", &["error"], 0.0);
    error_label.set_wrap(true);
    error_label.set_max_width_chars(ERROR_WIDTH_CHARS);
    error_label.set_visible(false);
    settings.append(&error_label);
    page.append(&settings);
    Settings {
        auto_switch,
        auto_detail,
        zone_button,
        zone_detail,
        manual,
        manual_date,
        hour_spin,
        minute_spin,
        am_toggle,
        pm_toggle,
        set_button,
        error_label,
    }
}

/// The time zone page: back, search and the list.
fn build_zones_page() -> (gtk4::Box, gtk4::Button, gtk4::SearchEntry, gtk4::ListBox) {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let back_button = gtk4::Button::with_label(PREVIOUS);
    back_button.add_css_class("flat-button");
    head.append(&back_button);
    head.append(&text_label("Time zone", &["month"], 0.0));
    page.append(&head);
    let zone_search = gtk4::SearchEntry::builder().placeholder_text("Search cities and regions").build();
    page.append(&zone_search);
    let zone_list = gtk4::ListBox::builder().selection_mode(gtk4::SelectionMode::Browse).build();
    let scroller = gtk4::ScrolledWindow::builder().hscrollbar_policy(gtk4::PolicyType::Never).vexpand(true).build();
    scroller.set_child(Some(&zone_list));
    page.append(&scroller);
    (page, back_button, zone_search, zone_list)
}

fn build_widgets() -> Widgets {
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    panel.add_css_class("panel"); // the shared glass style
    let header = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
    header.add_css_class("header-bar");
    let title = text_label("Clock & Calendar", &["title"], 0.0);
    title.set_hexpand(true);
    let settings_button = gtk4::Button::from_icon_name("emblem-system-symbolic");
    settings_button.add_css_class("icon-button");
    settings_button.set_tooltip_text(Some("Open Date & time settings"));
    settings_button.update_property(&[gtk4::accessible::Property::Label("Open Date & time settings")]);
    header.append(&title);
    header.append(&settings_button);
    panel.append(&header);
    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::SlideLeftRight)
        .transition_duration(TRANSITION_MS)
        .vhomogeneous(true)
        .hhomogeneous(true)
        .build();
    let main_page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let Face { display, am, pm, date_label, zone_label } = build_face(&main_page);
    let Calendar { month_label, today_button, prev_button, next_button, day_buttons } = build_calendar(&main_page);
    let Settings {
        auto_switch,
        auto_detail,
        zone_button,
        zone_detail,
        manual,
        manual_date,
        hour_spin,
        minute_spin,
        am_toggle,
        pm_toggle,
        set_button,
        error_label,
    } = build_settings(&main_page);
    stack.add_named(&main_page, Some("main"));
    let (page, back_button, zone_search, zone_list) = build_zones_page();
    stack.add_named(&page, Some("zones"));
    panel.append(&stack);
    Widgets {
        panel,
        stack,
        display,
        am,
        pm,
        date_label,
        zone_label,
        month_label,
        today_button,
        day_buttons,
        auto_switch,
        auto_detail,
        zone_button,
        zone_detail,
        manual,
        manual_date,
        hour_spin,
        minute_spin,
        am_toggle,
        pm_toggle,
        set_button,
        error_label,
        zone_search,
        zone_list,
        back_button,
        prev_button,
        next_button,
        settings_button,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_has_six_weeks_from_sunday() {
        let weeks = month_weeks(2026, 11); // 1 November 2026 is a Sunday
        assert_eq!(weeks.len(), 6);
        assert_eq!(weeks[0][0], Day { year: 2026, month: 11, day: 1 });
        assert_eq!(weeks[5][6], Day { year: 2026, month: 12, day: 12 });
        let february = month_weeks(2026, 2);
        assert_eq!(february[0][0], Day { year: 2026, month: 2, day: 1 });
        assert_eq!(weekday_names(), ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]);
    }

    #[test]
    fn zones_read_as_the_original_wrote_them() {
        let summer = glib::DateTime::from_utc(2026, 7, 1, 12, 0, 0.0).unwrap();
        assert_eq!(zone_offset("America/Los_Angeles", Some(&summer)), ("PDT".to_owned(), "UTC\u{2212}7".to_owned()));
        assert_eq!(zone_offset("Asia/Kolkata", Some(&summer)), ("IST".to_owned(), "UTC+5:30".to_owned()));
        assert_eq!(zone_offset("Asia/Dubai", Some(&summer)), (String::new(), "UTC+4".to_owned()));
        assert_eq!(zone_offset("UTC", Some(&summer)), ("UTC".to_owned(), "UTC".to_owned()));
        assert_eq!(zone_offset("Not/AZone", Some(&summer)), (String::new(), String::new()));
        assert_eq!(zone_city("America/Los_Angeles"), "Los Angeles");
        assert_eq!(timedatectl_error("Failed to set time zone: ACCESS DENIED"), "Set time zone: access denied");
        assert_eq!(timedatectl_error("  "), "That did not work");
    }

    #[test]
    fn the_clock_reads_like_a_watch() {
        let moment = glib::DateTime::from_utc(2026, 11, 20, 21, 5, 7.0).unwrap();
        assert_eq!(clock_text(&moment), (" 9".to_owned(), "05".to_owned(), "07".to_owned(), "PM".to_owned()));
        assert_eq!(long_date(Day { year: 2026, month: 11, day: 20 }), "Friday, November 20, 2026");
        let (glyphs, width) = glyph_layout(" 9");
        assert_eq!(glyphs.len(), 6);
        assert!((width - 192.78).abs() < 1e-3, "{width}");
        assert_eq!(display_size(), (260, 82));
    }
}
