// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Services/DateTimeFormatter/ApplicationDateTimeFormatter.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Services/DateTimeFormatter/SystemDateTimeFormatter.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Services/DateTimeFormatter/UniversalDateTimeFormatter.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Strings/en-US/Resources.resw (MIT)

//! Dates as Files shows them (SET-GEN-02). Its default "Application" format: within a week "2 hours ago",
//! "1 day ago", "Now"; otherwise the English long date ("Monday, November 23, 2026"). The long label (Properties,
//! tooltips) adds the time ("t": "3:45 PM") and, within a week, the short label.
//!
//! The other two of Files' `DateTimeFormats` say a date the same way everywhere: "System" with the locale's own
//! short date and time (Files: the culture's "g"; here the C library's locale, as every other program shows its
//! dates), "Universal" as `2026-11-25 15:04:55`. Neither changes while it is on screen.

use std::time::Duration;

use crate::calendar::LocalTime;

const MICROS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_MINUTE: i64 = 60;
const SECONDS_PER_HOUR: i64 = 3600;
const SECONDS_PER_DAY: i64 = 86_400;
const DAYS_PER_WEEK: i64 = 7;
const NOON: i64 = 12;
/// .NET's `DateTimeOffset` years outside which Files shows a blank (`offset.Year is <= 1601 or >= 9999`).
const FIRST_YEAR: i32 = 1601;
const LAST_YEAR: i32 = 9999;
const BLANK: &str = " ";

/// A moment: Unix microseconds and the local zone's offset then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    /// Microseconds since 1970-01-01 00:00 UTC.
    pub unix_micros: i64,
    /// The local offset from UTC at that moment, in seconds.
    pub utc_offset_seconds: i32,
}

impl Moment {
    /// The local time of `unix_micros` on this machine (GLib's time zone, as everything else on the desktop).
    #[must_use]
    pub fn local(unix_micros: i64) -> Self {
        let offset = glib::DateTime::from_unix_local(unix_micros.div_euclid(MICROS_PER_SECOND))
            .map_or(0, |d| i32::try_from(d.utc_offset().as_seconds()).unwrap_or(0));
        Self { unix_micros, utc_offset_seconds: offset }
    }

    /// Now, locally.
    #[must_use]
    pub fn now() -> Self {
        Self::local(glib::real_time())
    }

    fn calendar(self) -> LocalTime {
        LocalTime {
            unix_seconds: self.unix_micros.div_euclid(MICROS_PER_SECOND),
            utc_offset_seconds: self.utc_offset_seconds,
        }
    }
}

fn plural(count: i64, singular: &str, plural: &str) -> String {
    if count == 1 { singular.to_owned() } else { plural.replace("{0}", &count.to_string()) }
}

/// English "t": "3:45 PM".
#[must_use]
pub fn short_time(moment: Moment) -> String {
    let local = moment.calendar();
    let seconds_today = (local.unix_seconds + i64::from(local.utc_offset_seconds)).rem_euclid(SECONDS_PER_DAY);
    let hour = seconds_today / SECONDS_PER_HOUR;
    let minute = seconds_today % SECONDS_PER_HOUR / SECONDS_PER_MINUTE;
    let twelve = if hour % NOON == 0 { NOON } else { hour % NOON };
    format!("{twelve}:{minute:02} {}", if hour < NOON { "AM" } else { "PM" })
}

/// Files' short label of `offset`, seen at `now` (`ToShortLabel`).
#[must_use]
pub fn short_label(now: Moment, offset: Moment) -> String {
    let date = offset.calendar().date();
    if date.year <= FIRST_YEAR || date.year >= LAST_YEAR {
        return BLANK.to_owned();
    }
    let elapsed = now.unix_micros - offset.unix_micros;
    let seconds = elapsed.div_euclid(MICROS_PER_SECOND); // TimeSpan's components count whole units toward zero
    if elapsed < 0 {
        return date.long_date();
    }
    let days = seconds / SECONDS_PER_DAY;
    let hours = seconds / SECONDS_PER_HOUR;
    let minutes = seconds / SECONDS_PER_MINUTE;
    if days >= DAYS_PER_WEEK {
        date.long_date()
    } else if days >= 2 {
        plural(days, "1 day ago", "{0} days ago")
    } else if days >= 1 {
        "1 day ago".to_owned()
    } else if hours >= 2 {
        plural(hours % 24, "1 hour ago", "{0} hours ago")
    } else if hours >= 1 {
        "1 hour ago".to_owned()
    } else if minutes >= 2 {
        plural(minutes % 60, "1 minute ago", "{0} minutes ago")
    } else if minutes >= 1 {
        "1 minute ago".to_owned()
    } else if seconds >= 2 {
        plural(seconds % 60, "1 second ago", "{0} seconds ago")
    } else if seconds >= 1 {
        "1 second ago".to_owned()
    } else {
        "Now".to_owned()
    }
}

/// When what [`short_label`] says of `offset` changes next, seen at `now` (None: it stays as it is).
#[must_use]
pub fn next_change(now: Moment, offset: Moment) -> Option<Duration> {
    const DAY: i64 = SECONDS_PER_DAY * MICROS_PER_SECOND;
    const HOUR: i64 = SECONDS_PER_HOUR * MICROS_PER_SECOND;
    const MINUTE: i64 = SECONDS_PER_MINUTE * MICROS_PER_SECOND;
    let elapsed = now.unix_micros - offset.unix_micros;
    let unit = match elapsed {
        _ if elapsed < 0 => return u64::try_from(-elapsed).ok().map(Duration::from_micros), // it comes
        _ if elapsed >= DAYS_PER_WEEK * DAY => return None,
        _ if elapsed >= DAY => DAY,
        _ if elapsed >= HOUR => HOUR,
        _ if elapsed >= MINUTE => MINUTE,
        _ => MICROS_PER_SECOND,
    };
    u64::try_from(unit - elapsed % unit).ok().map(Duration::from_micros)
}

/// Files' long label (`ToLongLabel`): the long date and time, and within a week the short label too.
#[must_use]
pub fn long_label(now: Moment, offset: Moment) -> String {
    let date = offset.calendar().date();
    if date.year <= FIRST_YEAR || date.year >= LAST_YEAR {
        return BLANK.to_owned();
    }
    let elapsed = now.unix_micros - offset.unix_micros;
    let text = format!("{} {}", date.long_date(), short_time(offset));
    if (0..DAYS_PER_WEEK * SECONDS_PER_DAY * MICROS_PER_SECOND).contains(&elapsed) {
        format!("{text} {}", short_label(now, offset))
    } else {
        text
    }
}

/// Files' `DateTimeFormats` (Settings › General › Date format), with its numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DateFormat {
    /// "Application": how long ago, within a week (Files' default).
    #[default]
    Application = 0,
    /// "System": the locale's short date and time.
    System = 1,
    /// "Universal": `yyyy-MM-dd HH:mm:ss`.
    Universal = 2,
}

/// `UniversalDateTimeFormatter`'s `"yyyy-MM-dd HH:mm:ss"`.
const UNIVERSAL: &str = "%Y-%m-%d %H:%M:%S";
/// The locale's date (`%x`), and its time of day without seconds: with its AM/PM word where it has one ("g").
const LOCALE_DATE: &str = "%x";
const LOCALE_TIME_12: &str = "%-I:%M %p";
const LOCALE_TIME_24: &str = "%H:%M";
const LOCALE_AM_PM: &str = "%p";

/// The moment's wall-clock time (a UTC date and time holding the local fields: only they are formatted).
fn local(moment: Moment) -> Option<glib::DateTime> {
    let seconds = moment.unix_micros.div_euclid(MICROS_PER_SECOND) + i64::from(moment.utc_offset_seconds);
    glib::DateTime::from_unix_utc(seconds).ok()
}

fn formatted(moment: Moment, format: &str) -> String {
    local(moment).and_then(|time| time.format(format).ok()).map(|text| text.to_string()).unwrap_or_default()
}

fn in_range(moment: Moment) -> bool {
    let year = moment.calendar().date().year;
    year > FIRST_YEAR && year < LAST_YEAR
}

/// `SystemDateTimeFormatter.ToShortLabel`: the locale's short date and time.
fn system_label(offset: Moment) -> String {
    let time = if formatted(offset, LOCALE_AM_PM).is_empty() { LOCALE_TIME_24 } else { LOCALE_TIME_12 };
    format!("{} {}", formatted(offset, LOCALE_DATE), formatted(offset, time))
}

impl DateFormat {
    /// `IDateTimeFormatter.ToShortLabel` of `offset`, seen at `now`.
    #[must_use]
    pub fn short_label(self, now: Moment, offset: Moment) -> String {
        match self {
            Self::Application => short_label(now, offset),
            _ if !in_range(offset) => BLANK.to_owned(),
            Self::System => system_label(offset),
            Self::Universal => formatted(offset, UNIVERSAL),
        }
    }

    /// `IDateTimeFormatter.ToLongLabel`: "System" and "Universal" say the same as their short label.
    #[must_use]
    pub fn long_label(self, now: Moment, offset: Moment) -> String {
        match self {
            Self::Application => long_label(now, offset),
            Self::System | Self::Universal => self.short_label(now, offset),
        }
    }

    /// When the short label changes next (None: never; only "Application" says how long ago).
    #[must_use]
    pub fn next_change(self, now: Moment, offset: Moment) -> Option<Duration> {
        match self {
            Self::Application => next_change(now, offset),
            Self::System | Self::Universal => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONDAY_NOON: i64 = (1_795_392_000 + 12 * 3600) * MICROS_PER_SECOND; // 2026-11-23 12:00 UTC

    fn utc(micros: i64) -> Moment {
        Moment { unix_micros: micros, utc_offset_seconds: 0 }
    }

    fn ago(seconds: i64) -> String {
        short_label(utc(MONDAY_NOON), utc(MONDAY_NOON - seconds * MICROS_PER_SECOND))
    }

    #[test]
    fn the_other_formats_say_the_moment_itself() {
        let monday = utc(MONDAY_NOON - 5 * MICROS_PER_SECOND);
        let now = utc(MONDAY_NOON);
        assert_eq!(DateFormat::Universal.short_label(now, monday), "2026-11-23 11:59:55");
        assert_eq!(DateFormat::Universal.long_label(now, monday), "2026-11-23 11:59:55");
        let in_paris = Moment { utc_offset_seconds: 3600, ..monday };
        assert_eq!(DateFormat::Universal.short_label(now, in_paris), "2026-11-23 12:59:55", "local time");
        assert_eq!(DateFormat::Application.short_label(now, monday), "5 seconds ago");
        let system = DateFormat::System.short_label(now, monday);
        assert!(system.contains("11") && system.contains("23") && system.contains(":59"), "{system}");
        assert!(!system.contains(":55"), "the short time has no seconds: {system}");
        assert_eq!(DateFormat::Universal.next_change(now, monday), None, "it never changes");
        assert_eq!(DateFormat::Application.next_change(now, monday), next_change(now, monday));
        let ancient = utc(-12_000_000_000 * MICROS_PER_SECOND);
        assert_eq!(DateFormat::Universal.short_label(now, ancient), " ", "Files' blank outside .NET's years");
        assert_eq!(DateFormat::System.short_label(now, ancient), " ");
    }

    #[test]
    fn recent_dates_say_how_long_ago() {
        assert_eq!(ago(0), "Now");
        assert_eq!(ago(1), "1 second ago");
        assert_eq!(ago(59), "59 seconds ago");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(150), "2 minutes ago");
        assert_eq!(ago(3600), "1 hour ago");
        assert_eq!(ago(3 * 3600 + 5), "3 hours ago");
        assert_eq!(ago(86_400), "1 day ago");
        assert_eq!(ago(6 * 86_400 + 3600), "6 days ago");
    }

    #[test]
    fn older_and_future_dates_are_long_dates() {
        assert_eq!(ago(7 * 86_400), "Monday, November 16, 2026");
        assert_eq!(ago(-60), "Monday, November 23, 2026");
        assert_eq!(short_label(utc(MONDAY_NOON), utc(-12_000_000_000 * MICROS_PER_SECOND)), " ");
    }

    #[test]
    fn a_label_changes_exactly_when_it_is_said_to() {
        let at = |micros: i64| Moment { unix_micros: 1_700_000_000_000_000 + micros, ..Moment::now() };
        let offset = at(0);
        let (second, minute) = (1_000_000, 60_000_000);
        for elapsed in
            [0, 400_000, 59 * second, 61 * second, 59 * minute, 61 * minute, 30 * 60 * minute, 6 * 24 * 60 * minute]
        {
            let wait = i64::try_from(next_change(at(elapsed), offset).unwrap().as_micros()).unwrap();
            assert_eq!(short_label(at(elapsed), offset), short_label(at(elapsed + wait - 1), offset), "{elapsed}");
            assert_ne!(short_label(at(elapsed), offset), short_label(at(elapsed + wait), offset), "{elapsed}");
        }
        assert_eq!(next_change(at(8 * 24 * 60 * minute), offset), None, "a date stays as it is");
        assert_eq!(next_change(at(-5 * second), offset).unwrap().as_secs(), 5, "what is still to come");
    }

    #[test]
    fn long_labels_add_the_time() {
        let earlier = utc(MONDAY_NOON - 3 * 3600 * MICROS_PER_SECOND);
        assert_eq!(long_label(utc(MONDAY_NOON), earlier), "Monday, November 23, 2026 9:00 AM 3 hours ago");
        let old = utc(MONDAY_NOON - 30 * 86_400 * MICROS_PER_SECOND + 1800 * MICROS_PER_SECOND);
        assert_eq!(long_label(utc(MONDAY_NOON), old), "Saturday, October 24, 2026 12:30 PM");
        assert_eq!(short_time(utc(MONDAY_NOON - 12 * 3600 * MICROS_PER_SECOND)), "12:00 AM");
        let east = Moment { unix_micros: MONDAY_NOON, utc_offset_seconds: 3600 };
        assert_eq!(short_time(east), "1:00 PM");
    }
}
