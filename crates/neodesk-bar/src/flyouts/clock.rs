// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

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
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use neodesk_core::theme::model::{Rgb, Theme, WHITE};
use neodesk_core::theme::recolour;
use neodesk_services::calendar::{
    CalendarEvent, CalendarStore, Provider, Reminder, SecretServiceKeyring, sync as cal_sync,
};

use super::clock_tools::{ClockTab, ClockToolsUi, TOOLS_CSS};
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
/// Default Rose Gold lit gradient & glow (light rose -> rose gold, `#b76e79` glow).
const LIT_TOP: (f64, f64, f64) = (0.99, 0.90, 0.88);
const LIT_BOTTOM: (f64, f64, f64) = (0.80, 0.50, 0.56);
const GLOW: (f64, f64, f64) = (0.72, 0.43, 0.47);
/// (stroke width in segment thicknesses, alpha).
const GLOW_PASSES: [(f64, f64); 3] = [(1.6, 0.06), (1.0, 0.10), (0.5, 0.16)];

/// Lit segment gradient and outer glow colours for the seven-segment display in the active theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockPalette {
    /// Top stop of each lit segment's vertical gradient.
    pub lit_top: (f64, f64, f64),
    /// Bottom stop of each lit segment's vertical gradient (also used for the colon).
    pub lit_bottom: (f64, f64, f64),
    /// Outer soft glow colour around lit segments.
    pub glow: (f64, f64, f64),
}

impl ClockPalette {
    /// Derive the seven-segment display palette from `theme`.
    ///
    /// Rose Gold (and `None`) keeps its exact canonical rose-gold metallic stops; every other theme derives pure-hue
    /// bright-to-accent stops (`hi -> accent/accent_text`) plus its `accent` glow with zero rose-gold channel bleed.
    #[must_use]
    pub fn for_theme(theme: Option<&Theme>) -> Self {
        let Some(theme) = theme else {
            return Self { lit_top: LIT_TOP, lit_bottom: LIT_BOTTOM, glow: GLOW };
        };
        if theme.key == recolour::SOURCE_THEME {
            return Self { lit_top: LIT_TOP, lit_bottom: LIT_BOTTOM, glow: GLOW };
        }
        let rgb_f64 = |c: Rgb| (f64::from(c.r) / 255.0, f64::from(c.g) / 255.0, f64::from(c.b) / 255.0);
        Self {
            lit_top: rgb_f64(theme.hi.mix(WHITE, 0.20)),
            lit_bottom: rgb_f64(theme.accent.mix(theme.accent_text, 0.35)),
            glow: rgb_f64(theme.accent),
        }
    }
}
/// Maximum combined events and reminders shown in the flyout agenda for a selected day.
const MAX_AGENDA_ITEMS: usize = 8;
const DISPLAY_TOP: f64 = 10.0;
const DISPLAY_PAD: f64 = 20.0;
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
window.dropdown button.day.has-events { box-shadow: inset 0 -2px 0 #d79aa3; }
window.dropdown button.day.selected { box-shadow: inset 0 0 0 1px #e0bfb8; }
window.dropdown button.day.selected.has-events { box-shadow: inset 0 0 0 1px #e0bfb8, inset 0 -2px 0 #d79aa3; }
window.dropdown button.day.today { background: linear-gradient(180deg, #d79aa3, #b76e79); color: #1a0f12;
                   font-weight: bold; box-shadow: 0 0 10px rgba(183, 110, 121, 0.55); }
window.dropdown .agenda-box { margin-top: 10px; padding-top: 8px; border-top: 1px solid rgba(224, 191, 184, 0.14); }
window.dropdown .agenda-heading { font-size: 8.5pt; font-weight: bold; letter-spacing: 0.8px;
                                  color: rgba(224, 191, 184, 0.55); margin-bottom: 4px; }
window.dropdown .agenda-item { font-size: 9.5pt; color: #f0d4cf; }
window.dropdown .agenda-item.done { color: rgba(224, 191, 184, 0.45); text-decoration: line-through; }
window.dropdown .agenda-meta { font-size: 8.5pt; color: rgba(224, 191, 184, 0.62); }
window.dropdown .agenda-empty { font-size: 9pt; color: rgba(224, 191, 184, 0.50); }
window.dropdown button.agenda-action { background: none; border: none; box-shadow: none; color: #b76e79;
                                       min-width: 24px; min-height: 24px; padding: 0 4px; border-radius: 7px; }
window.dropdown button.agenda-action:hover { background: rgba(224, 191, 184, 0.10); color: #f0d4cf; }
window.dropdown button.agenda-rem-check { background: none; border: none; box-shadow: none; color: #d79aa3;
                                          min-width: 22px; min-height: 22px; padding: 0; border-radius: 6px; font-size: 11pt; }
window.dropdown button.agenda-rem-check:hover { background: rgba(224, 191, 184, 0.12); color: #f0d4cf; }
window.dropdown button.agenda-rem-dismiss { background: none; border: none; box-shadow: none;
                                            color: rgba(224, 191, 184, 0.46); min-width: 22px; min-height: 22px;
                                            padding: 0; border-radius: 6px; font-size: 9.5pt; }
window.dropdown button.agenda-rem-dismiss:hover { background: rgba(224, 191, 184, 0.12); color: #f0d4cf; }
window.dropdown .agenda-form { margin-top: 6px; padding: 8px; border-radius: 10px;
                               background: rgba(255, 255, 255, 0.04);
                               border: 1px solid rgba(224, 191, 184, 0.16); }
window.dropdown button.agenda-mode { background: rgba(255, 255, 255, 0.04); color: rgba(224, 191, 184, 0.72);
                                     border: 1px solid rgba(224, 191, 184, 0.16); border-radius: 7px;
                                     padding: 2px 10px; font-size: 8.5pt; font-weight: bold; min-height: 24px; }
window.dropdown button.agenda-mode.active { background: linear-gradient(180deg, #d79aa3, #b76e79); color: #1a0f12;
                                            border-color: transparent; }
window.dropdown .agenda-entry { background: rgba(0, 0, 0, 0.22); color: #f0d4cf;
                                border: 1px solid rgba(224, 191, 184, 0.20); border-radius: 8px;
                                padding: 4px 8px; font-size: 9pt; min-height: 26px; }
window.dropdown button.agenda-save { background: linear-gradient(180deg, #d79aa3, #b76e79); color: #1a0f12;
                                     border: none; border-radius: 8px; padding: 4px 10px; font-size: 9pt;
                                     font-weight: bold; min-height: 26px; }
window.dropdown .agenda-status { font-size: 8.5pt; color: rgba(224, 191, 184, 0.72); }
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

    /// ISO calendar date (`YYYY-MM-DD`).
    #[must_use]
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Subtitle metadata for a synced calendar event (plain text).
#[must_use]
pub fn format_event_meta(event: &CalendarEvent) -> String {
    let mut parts: Vec<String> = Vec::new();
    if event.all_day {
        if !event.end_date.is_empty() && event.end_date != event.start_date {
            parts.push(format!("All day ({} \u{2013} {})", event.start_date, event.end_date));
        } else {
            parts.push("All day".to_owned());
        }
    } else if !event.start_time.is_empty() && !event.end_time.is_empty() {
        parts.push(format!("{}\u{2013}{}", event.start_time, event.end_time));
    } else if !event.start_time.is_empty() {
        parts.push(event.start_time.clone());
    }
    if !event.location.is_empty() {
        parts.push(event.location.clone());
    }
    parts.push(event.provider.label().to_owned());
    parts.join(" \u{00b7} ")
}

/// Subtitle metadata for a synced or local reminder (plain text).
#[must_use]
pub fn format_reminder_meta(reminder: &Reminder) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(if reminder.completed {
        "Done".to_owned()
    } else if !reminder.due_time.is_empty() {
        format!("Due {}", reminder.due_time)
    } else if reminder.due_date.is_empty() {
        "Reminder".to_owned()
    } else {
        "Due".to_owned()
    });
    if !reminder.list_name.is_empty() {
        parts.push(reminder.list_name.clone());
    }
    parts.push(reminder.provider.label().to_owned());
    parts.join(" \u{00b7} ")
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

/// One digit, its lit segments glowing and filled with the active theme's vertical gradient.
fn draw_digit(cr: &cairo::Context, digit: char, w: f64, h: f64, t: f64, palette: ClockPalette) {
    let paths = segment_paths(w, h, t, (t * 0.14).max(0.8));
    let lit = segments(digit);
    for (width, alpha) in GLOW_PASSES {
        // soft glow around lit segments
        for name in lit.chars() {
            trace(cr, &paths[&name]);
        }
        cr.set_source_rgba(palette.glow.0, palette.glow.1, palette.glow.2, alpha);
        cr.set_line_width(t * width);
        cr.set_line_join(cairo::LineJoin::Round);
        let _ = cr.stroke();
    }
    let gradient = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    gradient.add_color_stop_rgb(0.0, palette.lit_top.0, palette.lit_top.1, palette.lit_top.2);
    gradient.add_color_stop_rgb(1.0, palette.lit_bottom.0, palette.lit_bottom.1, palette.lit_bottom.2);
    for name in lit.chars() {
        trace(cr, &paths[&name]);
    }
    let _ = cr.set_source(&gradient);
    let _ = cr.fill();
}

/// The two dots between hours and minutes.
fn draw_colon(cr: &cairo::Context, x: f64, h: f64, t: f64, palette: ClockPalette) {
    for y in [h * 0.32, h * 0.70] {
        cr.rectangle(x - t / 2.0, y - t / 2.0, t, t);
    }
    cr.set_source_rgb(palette.lit_bottom.0, palette.lit_bottom.1, palette.lit_bottom.2);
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
/// in `width`, painted in the active bar theme.
pub fn draw_display(cr: &cairo::Context, width: f64, hour: &str, minute: &str, second: &str) {
    let palette = ClockPalette::for_theme(theming::current().as_ref());
    draw_display_with_palette(cr, width, hour, minute, second, palette);
}

/// Like [`draw_display`], using an explicit [`ClockPalette`].
pub fn draw_display_with_palette(
    cr: &cairo::Context,
    width: f64,
    hour: &str,
    minute: &str,
    second: &str,
    palette: ClockPalette,
) {
    let (glyphs, content) = glyph_layout(hour);
    let (small_w, small_h) = (DIGIT_W * SMALL_SCALE * 1.1, DIGIT_H * SMALL_SCALE);
    cr.translate((width - content - SLANT * DIGIT_H) / 2.0 + SLANT * DIGIT_H, DISPLAY_TOP);
    cr.transform(cairo::Matrix::new(1.0, 0.0, -SLANT, 1.0, 0.0, 0.0));
    let nth = |text: &str, index: usize| text.chars().nth(index).unwrap_or(' ');
    for glyph in glyphs {
        let _ = cr.save();
        match glyph {
            Glyph::Colon(x) => draw_colon(cr, x, DIGIT_H, SEG_T * 0.95, palette),
            Glyph::Hour(ch, x) => {
                cr.translate(x, 0.0);
                draw_digit(cr, ch, DIGIT_W, DIGIT_H, SEG_T, palette);
            }
            Glyph::Minute(index, x) => {
                cr.translate(x, 0.0);
                draw_digit(cr, nth(minute, index), DIGIT_W, DIGIT_H, SEG_T, palette);
            }
            Glyph::Second(index, x) => {
                cr.translate(x, DIGIT_H - small_h);
                draw_digit(cr, nth(second, index), small_w, small_h, SEG_T * 0.55, palette);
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
    theming::install(display, "clock-tools", TOOLS_CSS, theming::APPLICATION);
}

// The flyout ---------------------------------------------------------------------------------------------------------

struct Widgets {
    panel: gtk4::Box,
    stack: gtk4::Stack,
    title_label: gtk4::Label,
    display: gtk4::DrawingArea,
    am: gtk4::Label,
    pm: gtk4::Label,
    date_label: gtk4::Label,
    zone_label: gtk4::Label,
    month_label: gtk4::Label,
    today_button: gtk4::Button,
    day_buttons: Vec<gtk4::Button>,
    prev_button: gtk4::Button,
    next_button: gtk4::Button,
    settings_button: gtk4::Button,
    agenda_box: gtk4::Box,
    agenda_heading: gtk4::Label,
    agenda_sync_btn: gtk4::Button,
    agenda_add_btn: gtk4::Button,
    agenda_form: gtk4::Box,
    agenda_event_mode: gtk4::Button,
    agenda_rem_mode: gtk4::Button,
    agenda_title_entry: gtk4::Entry,
    agenda_start_entry: gtk4::Entry,
    agenda_end_entry: gtk4::Entry,
    agenda_save_btn: gtk4::Button,
    agenda_status: gtk4::Label,
    agenda_list: gtk4::Box,
}

struct Inner {
    source: Rc<dyn TimeSource>,
    now: Now,
    flyout: Flyout,
    year: Cell<i32>,
    month: Cell<i32>,
    selected: Cell<Day>,
    today: Cell<Day>,
    tick: RefCell<Option<glib::SourceId>>,
    sync_busy: Cell<bool>,
    adding_reminder: Cell<bool>,
    shown: RefCell<(String, String, String, String)>,
    /// The day each calendar button shows, in the buttons' order.
    days: RefCell<Vec<Day>>,
    listener: Cell<Option<u64>>,
    widgets: Widgets,
    tools: ClockToolsUi,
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
        let tools = ClockToolsUi::attach(&widgets.panel, &widgets.stack, &widgets.title_label, Rc::clone(&now));
        let flyout = Self(Rc::new(Inner {
            source,
            flyout: Flyout::new(NAME, anchor, Align::Center, false),
            year: Cell::new(today.year),
            month: Cell::new(today.month),
            selected: Cell::new(today),
            today: Cell::new(today),
            tick: RefCell::new(None),
            sync_busy: Cell::new(false),
            adding_reminder: Cell::new(false),
            shown: RefCell::new(moment.as_ref().map_or_default(clock_text)),
            days: RefCell::new(Vec::new()),
            listener: Cell::new(None),
            widgets,
            tools,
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
        w.settings_button.connect_clicked(move |_| {
            Self::with(&weak, ClockFlyout::close);
            frame::open_settings("datetime");
        });
        let weak = self.weak();
        w.agenda_sync_btn.connect_clicked(move |_| Self::with(&weak, ClockFlyout::sync_calendars_async));
        let weak = self.weak();
        w.agenda_add_btn.connect_clicked(move |_| {
            Self::with(&weak, |f| {
                let show = !f.0.widgets.agenda_form.is_visible();
                f.0.widgets.agenda_form.set_visible(show);
                f.0.widgets.agenda_status.set_visible(false);
                if show {
                    f.0.widgets.agenda_title_entry.grab_focus();
                }
            });
        });
        let weak = self.weak();
        w.agenda_event_mode.connect_clicked(move |_| Self::with(&weak, |f| f.set_add_mode(false)));
        let weak = self.weak();
        w.agenda_rem_mode.connect_clicked(move |_| Self::with(&weak, |f| f.set_add_mode(true)));
        let weak = self.weak();
        w.agenda_save_btn.connect_clicked(move |_| Self::with(&weak, ClockFlyout::submit_new_event));
        let weak = self.weak();
        w.agenda_title_entry.connect_activate(move |_| Self::with(&weak, ClockFlyout::submit_new_event));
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
        self.0.tools.select_tab(ClockTab::Clock);
        self.render_calendar();
        self.redraw();
        let weak = self.weak();
        let key = self.0.source.listeners().add(Rc::new(move || Self::with(&weak, ClockFlyout::redraw)));
        self.0.listener.set(Some(key));
        self.0.source.refresh();
        self.tick();
        let source = Rc::clone(&self.0.source);
        self.0.flyout.every(REFRESH, Rc::new(move || source.refresh()));
        let weak_sync = self.weak();
        self.0
            .flyout
            .every(cal_sync::SYNC_INTERVAL, Rc::new(move || Self::with(&weak_sync, ClockFlyout::sync_calendars_async)));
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
            self.0.tools.select_tab(ClockTab::Clock);
            self.render_calendar();
        }
    }

    // The calendar ------------------------------------------------------------------------------------------------

    /// The month in view, today and the selected day marked, plus synced agenda items when accounts are linked.
    fn render_calendar(&self) {
        let w = &self.0.widgets;
        let (year, month, today, selected) =
            (self.0.year.get(), self.0.month.get(), self.0.today.get(), self.0.selected.get());
        w.month_label.set_label(&Day { year, month, day: 1 }.format("%B %Y"));
        w.today_button.set_visible((year, month) != (today.year, today.month) || selected != today);
        let dates: Vec<Day> = month_weeks(year, month).into_iter().flatten().collect();
        self.0.days.replace(dates.clone());
        let (marked, agenda) = load_calendar_agenda(&dates, selected, today);
        for (button, day) in w.day_buttons.iter().zip(dates) {
            button.set_label(&day.day.to_string());
            let has_events = marked.contains(&day.iso());
            for (name, on) in [
                ("other", day.month != month),
                ("today", day == today),
                ("selected", day == selected && day != today),
                ("weekend", matches!(day.weekday(), 5 | 6)),
                ("has-events", has_events),
            ] {
                if on {
                    button.add_css_class(name);
                } else {
                    button.remove_css_class(name);
                }
            }
        }
        self.render_agenda_items(selected, today, agenda.as_ref());
    }

    fn set_add_mode(&self, is_reminder: bool) {
        self.0.adding_reminder.set(is_reminder);
        let w = &self.0.widgets;
        if is_reminder {
            w.agenda_event_mode.remove_css_class("active");
            w.agenda_rem_mode.add_css_class("active");
            w.agenda_title_entry.set_placeholder_text(Some("Reminder title…"));
            w.agenda_start_entry.set_placeholder_text(Some("Time (HH:MM)"));
            w.agenda_end_entry.set_visible(false);
        } else {
            w.agenda_rem_mode.remove_css_class("active");
            w.agenda_event_mode.add_css_class("active");
            w.agenda_title_entry.set_placeholder_text(Some("Event title…"));
            w.agenda_start_entry.set_placeholder_text(Some("09:00"));
            w.agenda_end_entry.set_visible(true);
        }
        w.agenda_title_entry.grab_focus();
    }

    fn toggle_reminder_completed(&self, rem: Reminder) {
        let next_done = !rem.completed;
        if let Ok(store) = CalendarStore::open_default() {
            let _ = store.set_reminder_completed(&rem.account_id, &rem.id, next_done);
        }
        self.render_calendar();
        if matches!(rem.provider, Provider::Google | Provider::Microsoft) {
            std::thread::spawn(move || {
                if let Ok(store) = CalendarStore::open_default()
                    && let Some(acc) = store.accounts().unwrap_or_default().into_iter().find(|a| a.id == rem.account_id)
                    && cal_sync::complete_remote_reminder(&acc, &SecretServiceKeyring, &rem, next_done).is_ok()
                {
                    let _ = store.clear_reminder_pending_completion(&rem.account_id, &rem.id);
                }
            });
        }
    }

    fn dismiss_reminder_item(&self, rem: &Reminder) {
        if let Ok(store) = CalendarStore::open_default() {
            let _ = store.dismiss_reminder(&rem.account_id, &rem.id);
        }
        self.render_calendar();
    }

    fn render_agenda_items(&self, selected: Day, today: Day, agenda: Option<&DayAgenda>) {
        let w = &self.0.widgets;
        clear_box(&w.agenda_list);
        let Some(agenda) = agenda else {
            w.agenda_box.set_visible(false);
            return;
        };
        let label = if selected == today { "TODAY".to_owned() } else { selected.format("%b %d").to_uppercase() };
        w.agenda_heading.set_label(&format!("AGENDA \u{00b7} {label}"));
        let mut shown = 0usize;
        for ev in &agenda.events {
            if shown >= MAX_AGENDA_ITEMS {
                break;
            }
            let row = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            let title = text_label(&ev.title, &["agenda-item"], 0.0);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let meta = text_label(&format_event_meta(ev), &["agenda-meta"], 0.0);
            meta.set_ellipsize(pango::EllipsizeMode::End);
            row.append(&title);
            row.append(&meta);
            w.agenda_list.append(&row);
            shown += 1;
        }
        for rem in &agenda.reminders {
            if shown >= MAX_AGENDA_ITEMS {
                break;
            }
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let check = gtk4::Button::with_label(if rem.completed { "\u{2611}" } else { "\u{2610}" });
            check.add_css_class("agenda-rem-check");
            check.set_valign(gtk4::Align::Center);
            check.set_tooltip_text(Some(if rem.completed { "Mark incomplete" } else { "Mark completed" }));
            let weak_c = self.weak();
            let rem_c = rem.clone();
            check.connect_clicked(move |_| Self::with(&weak_c, |f| f.toggle_reminder_completed(rem_c.clone())));

            let text_col = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).hexpand(true).build();
            let title_classes: &[&str] = if rem.completed { &["agenda-item", "done"] } else { &["agenda-item"] };
            let title = text_label(&rem.title, title_classes, 0.0);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let meta = text_label(&format_reminder_meta(rem), &["agenda-meta"], 0.0);
            meta.set_ellipsize(pango::EllipsizeMode::End);
            text_col.append(&title);
            text_col.append(&meta);

            let dismiss = gtk4::Button::with_label("\u{00d7}");
            dismiss.add_css_class("agenda-rem-dismiss");
            dismiss.set_valign(gtk4::Align::Center);
            dismiss.set_tooltip_text(Some("Dismiss reminder"));
            let weak_d = self.weak();
            let rem_d = rem.clone();
            dismiss.connect_clicked(move |_| Self::with(&weak_d, |f| f.dismiss_reminder_item(&rem_d)));

            row.append(&check);
            row.append(&text_col);
            row.append(&dismiss);
            w.agenda_list.append(&row);
            shown += 1;
        }
        if shown == 0 {
            w.agenda_list.append(&text_label("No Events or Reminders", &["agenda-empty"], 0.0));
        }
        w.agenda_box.set_visible(true);
    }

    /// Page the calendar by `delta` months.
    pub fn shift_month(&self, delta: i32) {
        let month = self.0.year.get() * MONTHS_PER_YEAR + self.0.month.get() - 1 + delta;
        self.0.year.set(month.div_euclid(MONTHS_PER_YEAR));
        self.0.month.set(month.rem_euclid(MONTHS_PER_YEAR) + 1);
        self.0.tools.select_tab(ClockTab::Clock);
        self.render_calendar();
    }

    /// Back to this month, today selected.
    pub fn go_today(&self) {
        let today = self.0.today.get();
        self.0.year.set(today.year);
        self.0.month.set(today.month);
        self.0.selected.set(today);
        self.0.tools.select_tab(ClockTab::Clock);
        self.render_calendar();
    }

    fn pick_day(&self, button: &gtk4::Button) {
        let index = self.0.widgets.day_buttons.iter().position(|b| b == button);
        let Some(picked) = index.and_then(|i| self.0.days.borrow().get(i).copied()) else { return };
        self.0.selected.set(picked);
        if picked.month != self.0.month.get() {
            self.0.year.set(picked.year);
            self.0.month.set(picked.month);
        }
        self.0.tools.select_tab(ClockTab::Clock);
        self.render_calendar();
    }

    // Keys --------------------------------------------------------------------------------------------------------

    /// Page Up/Down and Home on the calendar.
    fn on_key(&self, keyval: gdk::Key) -> bool {
        match keyval {
            gdk::Key::Page_Up => self.shift_month(-1),
            gdk::Key::Page_Down => self.shift_month(1),
            gdk::Key::Home => self.go_today(),
            _ => return false,
        }
        true
    }

    /// Click a button of the flyout by its label (for showing fixed states: "Today", "›", "‹").
    pub fn click(&self, label: &str) {
        let w = &self.0.widgets;
        let buttons = [&w.today_button, &w.prev_button, &w.next_button];
        if let Some(button) = buttons.into_iter().find(|b| b.label().as_deref() == Some(label)) {
            button.emit_clicked();
        }
    }

    /// Background non-blocking sync of all linked Google, Microsoft, and Apple calendars (`H265`).
    fn sync_calendars_async(&self) {
        if self.0.sync_busy.replace(true) {
            return;
        }
        let w = &self.0.widgets;
        w.agenda_sync_btn.set_sensitive(false);
        w.agenda_status.set_label("Syncing calendars…");
        w.agenda_status.set_visible(true);
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let msg = match CalendarStore::default_path().and_then(|p| CalendarStore::open(&p)) {
                Ok(mut store) => {
                    let outcomes = cal_sync::sync_all(&mut store, &SecretServiceKeyring);
                    let errs: Vec<String> = outcomes.iter().filter_map(|o| o.error.clone()).collect();
                    let evs: usize = outcomes.iter().map(|o| o.events).sum();
                    let rems: usize = outcomes.iter().map(|o| o.reminders).sum();
                    if errs.is_empty() {
                        format!("Synced {evs} events · {rems} reminders")
                    } else {
                        format!("Sync error: {}", errs[0])
                    }
                }
                Err(err) => format!("Sync error: {err}"),
            };
            let _ = tx.send(msg);
        });
        let weak = self.weak();
        glib::timeout_add_local(Duration::from_millis(120), move || match rx.try_recv() {
            Ok(msg) => {
                Self::with(&weak, |f| {
                    f.0.sync_busy.set(false);
                    f.0.widgets.agenda_sync_btn.set_sensitive(true);
                    f.0.widgets.agenda_status.set_label(&msg);
                    f.0.widgets.agenda_status.set_visible(true);
                    f.render_calendar();
                });
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Self::with(&weak, |f| {
                    f.0.sync_busy.set(false);
                    f.0.widgets.agenda_sync_btn.set_sensitive(true);
                });
                glib::ControlFlow::Break
            }
        });
    }

    /// Create a calendar event or reminder on the user's primary linked OAuth account (or local store) (`H265`, `H269`).
    fn submit_new_event(&self) {
        if self.0.sync_busy.get() {
            return;
        }
        let is_reminder = self.0.adding_reminder.get();
        let w = &self.0.widgets;
        let title = w.agenda_title_entry.text().trim().to_owned();
        if title.is_empty() {
            w.agenda_status.set_label(if is_reminder {
                "Enter a reminder first"
            } else {
                "Enter an event title first"
            });
            w.agenda_status.set_visible(true);
            return;
        }
        let start_time = w.agenda_start_entry.text().trim().to_owned();
        let end_time = w.agenda_end_entry.text().trim().to_owned();
        let all_day = start_time.is_empty();
        let date = self.0.selected.get().iso();

        self.0.sync_busy.set(true);
        w.agenda_save_btn.set_sensitive(false);
        w.agenda_status.set_label(if is_reminder { "Saving reminder…" } else { "Saving event…" });
        w.agenda_status.set_visible(true);

        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let _ = tx.send(save_agenda_item(is_reminder, &title, &date, &start_time, &end_time, all_day));
        });

        let weak = self.weak();
        glib::timeout_add_local(Duration::from_millis(120), move || match rx.try_recv() {
            Ok(outcome) => {
                Self::with(&weak, |f| {
                    f.0.sync_busy.set(false);
                    f.0.widgets.agenda_save_btn.set_sensitive(true);
                    match outcome {
                        Ok(msg) => {
                            f.0.widgets.agenda_title_entry.set_text("");
                            f.0.widgets.agenda_start_entry.set_text("");
                            f.0.widgets.agenda_end_entry.set_text("");
                            f.0.widgets.agenda_form.set_visible(false);
                            f.0.widgets.agenda_status.set_label(&msg);
                            f.0.widgets.agenda_status.set_visible(true);
                            f.render_calendar();
                        }
                        Err(err) => {
                            f.0.widgets.agenda_status.set_label(&err);
                            f.0.widgets.agenda_status.set_visible(true);
                        }
                    }
                });
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Self::with(&weak, |f| {
                    f.0.sync_busy.set(false);
                    f.0.widgets.agenda_save_btn.set_sensitive(true);
                });
                glib::ControlFlow::Break
            }
        });
    }
}

fn save_agenda_item(
    is_reminder: bool,
    title: &str,
    date: &str,
    start_time: &str,
    end_time: &str,
    all_day: bool,
) -> Result<String, String> {
    let path = CalendarStore::default_path().map_err(|e| e.0)?;
    let store = CalendarStore::open(&path).map_err(|e| e.0)?;
    let accounts = store.accounts().map_err(|e| e.0)?;
    if is_reminder {
        if let Some(acc) =
            accounts.iter().find(|a| a.enabled && matches!(a.provider, Provider::Google | Provider::Microsoft))
        {
            let input = cal_sync::NewReminder {
                title: title.to_owned(),
                due_date: date.to_owned(),
                due_time: start_time.to_owned(),
            };
            let created = cal_sync::create_remote_reminder(acc, &SecretServiceKeyring, &input).map_err(|e| e.0)?;
            store.upsert_reminder(&created).map_err(|e| e.0)?;
            Ok(format!("Added reminder \"{title}\" to {}", acc.provider.label()))
        } else {
            store.create_local_reminder(title, date, start_time).map_err(|e| e.0)?;
            Ok(format!("Added local reminder \"{title}\""))
        }
    } else if let Some(acc) =
        accounts.iter().find(|a| a.enabled && matches!(a.provider, Provider::Google | Provider::Microsoft))
    {
        let input = cal_sync::NewCalendarEvent {
            title: title.to_owned(),
            date: date.to_owned(),
            start_time: start_time.to_owned(),
            end_time: end_time.to_owned(),
            location: String::new(),
            all_day,
        };
        let created = cal_sync::create_remote_event(acc, &SecretServiceKeyring, &input).map_err(|e| e.0)?;
        store.upsert_event(&created).map_err(|e| e.0)?;
        Ok(format!("Added \"{title}\" to {}", acc.provider.label()))
    } else if accounts.iter().any(|a| a.enabled) {
        Err("Creating events requires a linked Google or Microsoft account".to_owned())
    } else {
        Err("Connect a Google or Microsoft account in Settings first".to_owned())
    }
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

struct AgendaWidgets {
    root: gtk4::Box,
    heading: gtk4::Label,
    sync_btn: gtk4::Button,
    add_btn: gtk4::Button,
    form: gtk4::Box,
    event_mode: gtk4::Button,
    rem_mode: gtk4::Button,
    title_entry: gtk4::Entry,
    start_entry: gtk4::Entry,
    end_entry: gtk4::Entry,
    save_btn: gtk4::Button,
    status: gtk4::Label,
    list: gtk4::Box,
}

fn build_agenda_widgets() -> AgendaWidgets {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    root.add_css_class("agenda-box");
    root.set_visible(false);
    let hdr = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(4).build();
    let heading = text_label("AGENDA", &["agenda-heading"], 0.0);
    heading.set_hexpand(true);
    let sync_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    sync_btn.add_css_class("agenda-action");
    sync_btn.set_tooltip_text(Some("Sync Calendars Now"));
    sync_btn.update_property(&[gtk4::accessible::Property::Label("Sync calendars now")]);
    let add_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    add_btn.add_css_class("agenda-action");
    add_btn.set_tooltip_text(Some("Add Event or Reminder"));
    add_btn.update_property(&[gtk4::accessible::Property::Label("Add event or reminder")]);
    hdr.append(&heading);
    hdr.append(&sync_btn);
    hdr.append(&add_btn);

    let form = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    form.add_css_class("agenda-form");
    form.set_visible(false);
    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let event_mode = gtk4::Button::with_label("Event");
    event_mode.add_css_class("agenda-mode");
    event_mode.add_css_class("active");
    event_mode.set_hexpand(true);
    let rem_mode = gtk4::Button::with_label("Reminder");
    rem_mode.add_css_class("agenda-mode");
    rem_mode.set_hexpand(true);
    mode_row.append(&event_mode);
    mode_row.append(&rem_mode);
    let title_entry = gtk4::Entry::builder().placeholder_text("Event title…").build();
    title_entry.add_css_class("agenda-entry");
    let time_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let start_entry = gtk4::Entry::builder().placeholder_text("09:00").width_chars(6).hexpand(true).build();
    start_entry.add_css_class("agenda-entry");
    let end_entry = gtk4::Entry::builder().placeholder_text("10:00").width_chars(6).hexpand(true).build();
    end_entry.add_css_class("agenda-entry");
    let save_btn = gtk4::Button::with_label("Add");
    save_btn.add_css_class("agenda-save");
    time_row.append(&start_entry);
    time_row.append(&end_entry);
    time_row.append(&save_btn);
    form.append(&mode_row);
    form.append(&title_entry);
    form.append(&time_row);

    let status = text_label("", &["agenda-status"], 0.0);
    status.set_visible(false);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    root.append(&hdr);
    root.append(&form);
    root.append(&status);
    root.append(&list);
    AgendaWidgets {
        root,
        heading,
        sync_btn,
        add_btn,
        form,
        event_mode,
        rem_mode,
        title_entry,
        start_entry,
        end_entry,
        save_btn,
        status,
        list,
    }
}

fn build_widgets() -> Widgets {
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    panel.add_css_class("panel"); // the shared glass style
    panel.set_width_request(frame::FLYOUT_WIDTH);
    let header = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
    header.add_css_class("header-bar");
    let title_label = text_label("Clock & Calendar", &["title"], 0.0);
    title_label.set_hexpand(true);
    let settings_button = gtk4::Button::from_icon_name("emblem-system-symbolic");
    settings_button.add_css_class("icon-button");
    settings_button.set_tooltip_text(Some("Open Date & Time Settings"));
    settings_button.update_property(&[gtk4::accessible::Property::Label("Open Date & Time Settings")]);
    header.append(&title_label);
    header.append(&settings_button);
    panel.append(&header);

    let stack = gtk4::Stack::builder().vhomogeneous(false).hhomogeneous(true).build();
    let clock_page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let Face { display, am, pm, date_label, zone_label } = build_face(&clock_page);
    let Calendar { month_label, today_button, prev_button, next_button, day_buttons } = build_calendar(&clock_page);
    let agenda = build_agenda_widgets();
    clock_page.append(&agenda.root);
    stack.add_named(&clock_page, Some(ClockTab::Clock.stack_name()));
    panel.append(&stack);

    Widgets {
        panel,
        stack,
        title_label,
        display,
        am,
        pm,
        date_label,
        zone_label,
        month_label,
        today_button,
        day_buttons,
        prev_button,
        next_button,
        settings_button,
        agenda_box: agenda.root,
        agenda_heading: agenda.heading,
        agenda_sync_btn: agenda.sync_btn,
        agenda_add_btn: agenda.add_btn,
        agenda_form: agenda.form,
        agenda_event_mode: agenda.event_mode,
        agenda_rem_mode: agenda.rem_mode,
        agenda_title_entry: agenda.title_entry,
        agenda_start_entry: agenda.start_entry,
        agenda_end_entry: agenda.end_entry,
        agenda_save_btn: agenda.save_btn,
        agenda_status: agenda.status,
        agenda_list: agenda.list,
    }
}

struct DayAgenda {
    events: Vec<CalendarEvent>,
    reminders: Vec<Reminder>,
}

fn load_calendar_agenda(dates: &[Day], selected: Day, today: Day) -> (HashSet<String>, Option<DayAgenda>) {
    let Ok(path) = CalendarStore::default_path() else { return (HashSet::new(), None) };
    if !path.is_file() {
        return (HashSet::new(), None);
    }
    let Ok(store) = CalendarStore::open(&path) else {
        return (HashSet::new(), None);
    };
    let has_accounts = store.accounts().is_ok_and(|accs| accs.iter().any(|acc| acc.enabled));
    let has_reminders = store.all_reminders(false).is_ok_and(|rems| !rems.is_empty());
    if !has_accounts && !has_reminders {
        return (HashSet::new(), None);
    }
    let mut months: Vec<(i32, i32)> = Vec::new();
    for day in dates {
        let key = (day.year, day.month);
        if !months.contains(&key) {
            months.push(key);
        }
    }
    let mut marked = HashSet::new();
    for (y, m) in months {
        if let Ok(days) = store.marked_dates_in_month(y, m) {
            marked.extend(days);
        }
    }
    let iso = selected.iso();
    let events = store.events_for_date(&iso).unwrap_or_default();
    let reminders = store.reminders_for_date(&iso, selected == today).unwrap_or_default();
    (marked, Some(DayAgenda { events, reminders }))
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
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

    #[test]
    fn agenda_metadata_formats_events_and_reminders() {
        use neodesk_services::calendar::Provider;

        assert_eq!(Day { year: 2026, month: 12, day: 3 }.iso(), "2026-12-03");
        let timed = CalendarEvent {
            id: "1".into(),
            account_id: "a".into(),
            provider: Provider::Apple,
            title: "Dentist".into(),
            start_date: "2026-12-03".into(),
            end_date: "2026-12-03".into(),
            start_time: "14:00".into(),
            end_time: "15:00".into(),
            location: "Main St".into(),
            all_day: false,
        };
        assert_eq!(format_event_meta(&timed), "14:00\u{2013}15:00 \u{00b7} Main St \u{00b7} Apple iCloud");
        let all_day = CalendarEvent { all_day: true, location: String::new(), provider: Provider::Google, ..timed };
        assert_eq!(format_event_meta(&all_day), "All day \u{00b7} Google");
        let rem = Reminder {
            id: "r1".into(),
            account_id: "a".into(),
            provider: Provider::Microsoft,
            title: "Pay bill".into(),
            due_date: "2026-12-03".into(),
            due_time: String::new(),
            completed: false,
            dismissed: false,
            snoozed_until: 0,
            notified_at: 0,
            list_name: "Tasks".into(),
            list_id: String::new(),
        };
        assert_eq!(format_reminder_meta(&rem), "Due \u{00b7} Tasks \u{00b7} Microsoft");
        let timed_rem = Reminder { due_time: "14:30".into(), ..rem.clone() };
        assert_eq!(format_reminder_meta(&timed_rem), "Due 14:30 \u{00b7} Tasks \u{00b7} Microsoft");
        let done = Reminder { completed: true, ..rem };
        assert_eq!(format_reminder_meta(&done), "Done \u{00b7} Tasks \u{00b7} Microsoft");
    }

    #[test]
    fn digital_clock_palette_and_css_follow_every_builtin_theme() {
        use neodesk_core::theme::model;

        let rose = model::builtin("rose-gold").unwrap();
        let rose_pal = ClockPalette::for_theme(Some(&rose));
        assert_eq!(rose_pal, ClockPalette::for_theme(None));
        assert_eq!(rose_pal.lit_top, LIT_TOP);
        assert_eq!(rose_pal.lit_bottom, LIT_BOTTOM);
        assert_eq!(rose_pal.glow, GLOW);

        for key in ["slate", "powder-blue", "forest-green", "sand"] {
            let theme = model::builtin(key).unwrap();
            let pal = ClockPalette::for_theme(Some(&theme));
            assert_ne!(pal.lit_bottom, rose_pal.lit_bottom, "{key} must not stay rose gold");
            assert_ne!(pal.glow, rose_pal.glow, "{key} glow must match theme accent");
            assert!((pal.glow.0 - f64::from(theme.accent.r) / 255.0).abs() < 1e-6);
            assert!((pal.glow.1 - f64::from(theme.accent.g) / 255.0).abs() < 1e-6);
            assert!((pal.glow.2 - f64::from(theme.accent.b) / 255.0).abs() < 1e-6);
            if key == "forest-green" {
                assert!(pal.lit_bottom.1 > pal.lit_bottom.0 && pal.lit_bottom.1 > pal.lit_bottom.2);
                assert!(pal.lit_top.1 >= pal.lit_top.0 && pal.lit_top.1 >= pal.lit_top.2);
            } else if key == "slate" || key == "powder-blue" {
                assert!(pal.lit_bottom.2 > pal.lit_bottom.0);
                assert!(pal.lit_top.2 >= pal.lit_top.0);
            }
            for css in [CSS, TOOLS_CSS] {
                let themed = recolour::recolour(css, &theme).unwrap();
                for stale in ["#b76e79", "#e0bfb8", "#f0d4cf", "#d79aa3", "183, 110, 121", "224, 191, 184"] {
                    assert!(!themed.contains(stale), "{key} CSS still contains rose-gold colour {stale}");
                }
            }
        }
    }
}
