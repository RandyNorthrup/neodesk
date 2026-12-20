// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The offset from UTC at an instant, as glibc's `localtime` gives it (`tm_gmtoff`), which Python's `time` and
//! `datetime` read: the zone's `TZif` file (its transitions, then the yearly rule in its footer) or a POSIX `TZ`
//! string, found from `TZ` as glibc finds it.
//!
//! GLib's own time zones cannot stand in: they follow a footer's rule only to about the year 3000 and read a
//! negative daylight saving rule (Europe/Dublin's) wrongly after 2037, so the manual time's instant would differ
//! from the reference's.

use std::path::{Path, PathBuf};

const SECONDS_PER_DAY: i64 = 86_400;
const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_MINUTE: i64 = 60;
const DAYS_PER_YEAR: i64 = 365;
const EPOCH_YEAR: i64 = 1970;
/// A rule's change time when none is written (02:00).
const DEFAULT_CHANGE: i64 = 2 * SECONDS_PER_HOUR;
/// Where glibc looks for zones by name.
pub const TZDIR: &str = "/usr/share/zoneinfo";
/// The zone when `TZ` is not set.
pub const TZDEFAULT: &str = "/etc/localtime";
const MAGIC: &[u8; 4] = b"TZif";
const HEADER: usize = 44;
const DAYS_BEFORE_MONTH: [[i64; 13]; 2] = [
    [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365],
    [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366],
];
const MONTHS_PER_YEAR: i64 = 12;
const DAYS_PER_WEEK: i64 = 7;

/// When in the year a daylight saving rule changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Day {
    /// `Jn`: day 1 to 365, February 29th never counted.
    Julian(i64),
    /// `n`: day 0 to 365.
    Ordinal(i64),
    /// `Mm.w.d`: weekday `d` of week `w` (5: the last) of month `m`.
    Month(i64, i64, i64),
}

/// A change: the day and the local time of day (seconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Change {
    day: Day,
    seconds: i64,
}

/// A POSIX `TZ` rule: standard offset, and daylight saving with its start and end (offsets east of UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    standard: i64,
    daylight: Option<(i64, Change, Change)>,
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Leap days between 1970 and `year` (exclusive), glibc's `__leapdays`.
fn leap_days(year: i64) -> i64 {
    let before = |y: i64| (y - 1).div_euclid(4) - (y - 1).div_euclid(100) + (y - 1).div_euclid(400);
    before(year) - before(EPOCH_YEAR)
}

/// glibc's `compute_change`: the instant of `change` in `year`, its local time read with `offset`.
fn change_at(change: Change, year: i64, offset: i64) -> i64 {
    let leap = usize::from(is_leap(year));
    let mut t =
        if year > EPOCH_YEAR { ((year - EPOCH_YEAR) * DAYS_PER_YEAR + leap_days(year)) * SECONDS_PER_DAY } else { 0 };
    match change.day {
        Day::Julian(d) => {
            t += (d - 1) * SECONDS_PER_DAY;
            if d >= 60 && leap == 1 {
                t += SECONDS_PER_DAY;
            }
        }
        Day::Ordinal(d) => t += d * SECONDS_PER_DAY,
        Day::Month(m, n, d) => {
            let month = usize::try_from(m.clamp(1, MONTHS_PER_YEAR)).unwrap_or(1);
            let (before, end) = (DAYS_BEFORE_MONTH[leap][month - 1], DAYS_BEFORE_MONTH[leap][month]);
            t += before * SECONDS_PER_DAY;
            // Zeller's congruence: the weekday of the month's first day.
            let m1 = (m + 9) % MONTHS_PER_YEAR + 1;
            let yy0 = if m <= 2 { year - 1 } else { year };
            let (yy1, yy2) = (yy0 / 100, yy0 % 100);
            let mut dow = ((26 * m1 - 2) / 10 + 1 + yy2 + yy2 / 4 + yy1 / 4 - 2 * yy1) % DAYS_PER_WEEK;
            if dow < 0 {
                dow += DAYS_PER_WEEK;
            }
            let mut day = d - dow;
            if day < 0 {
                day += DAYS_PER_WEEK;
            }
            for _ in 1..n {
                if day + DAYS_PER_WEEK >= end - before {
                    break;
                }
                day += DAYS_PER_WEEK;
            }
            t += day * SECONDS_PER_DAY;
        }
    }
    t - offset + change.seconds
}

/// The UTC year of `unix`.
fn year_of(unix: i64) -> i64 {
    // Howard Hinnant's civil_from_days.
    let z = unix.div_euclid(SECONDS_PER_DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + i64::from(month <= 2)
}

impl Rule {
    /// glibc's `__tz_compute`: the offset at `unix`.
    fn offset(&self, unix: i64) -> i64 {
        let Some((daylight, start, end)) = self.daylight else { return self.standard };
        let year = year_of(unix);
        let (begins, ends) = (change_at(start, year, self.standard), change_at(end, year, daylight));
        let summer = if begins > ends { unix < ends || unix >= begins } else { unix >= begins && unix < ends };
        if summer { daylight } else { self.standard }
    }
}

/// Reads a POSIX `TZ` string.
struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.at += 1;
            return true;
        }
        false
    }

    fn name(&mut self) -> Option<()> {
        if self.eat(b'<') {
            while self.peek()? != b'>' {
                self.at += 1;
            }
            self.at += 1;
            return Some(());
        }
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
            self.at += 1;
        }
        (self.at - start >= 3).then_some(())
    }

    fn number(&mut self) -> Option<i64> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        std::str::from_utf8(&self.text[start..self.at]).ok()?.parse().ok()
    }

    /// `[+-]hh[:mm[:ss]]` in seconds.
    fn time(&mut self) -> Option<i64> {
        let sign = if self.eat(b'-') {
            -1
        } else {
            self.eat(b'+');
            1
        };
        let mut seconds = self.number()? * SECONDS_PER_HOUR;
        if self.eat(b':') {
            seconds += self.number()? * SECONDS_PER_MINUTE;
            if self.eat(b':') {
                seconds += self.number()?;
            }
        }
        Some(sign * seconds)
    }

    fn change(&mut self) -> Option<Change> {
        let day = if self.eat(b'J') {
            Day::Julian(self.number()?)
        } else if self.eat(b'M') {
            let m = self.number()?;
            self.eat(b'.').then_some(())?;
            let w = self.number()?;
            self.eat(b'.').then_some(())?;
            Day::Month(m, w, self.number()?)
        } else {
            Day::Ordinal(self.number()?)
        };
        let seconds = if self.eat(b'/') { self.time()? } else { DEFAULT_CHANGE };
        Some(Change { day, seconds })
    }

    fn rule(&mut self) -> Option<Rule> {
        self.name()?;
        let standard = -self.time()?;
        if self.peek().is_none() {
            return Some(Rule { standard, daylight: None });
        }
        self.name()?;
        let daylight =
            if matches!(self.peek(), Some(b',') | None) { standard + SECONDS_PER_HOUR } else { -self.time()? };
        self.eat(b',').then_some(())?;
        let start = self.change()?;
        self.eat(b',').then_some(())?;
        let end = self.change()?;
        Some(Rule { standard, daylight: Some((daylight, start, end)) })
    }
}

fn parse_rule(text: &str) -> Option<Rule> {
    Parser { text: text.as_bytes(), at: 0 }.rule()
}

/// A time zone as glibc reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    transitions: Vec<i64>,
    /// The type after each transition.
    kinds: Vec<usize>,
    /// (offset east of UTC, daylight saving) of each type.
    types: Vec<(i64, bool)>,
    footer: Option<Rule>,
}

fn be_i64(bytes: &[u8]) -> Option<i64> {
    Some(i64::from_be_bytes(bytes.get(..8)?.try_into().ok()?))
}

fn be_i32(bytes: &[u8]) -> Option<i64> {
    Some(i64::from(i32::from_be_bytes(bytes.get(..4)?.try_into().ok()?)))
}

fn count(header: &[u8], index: usize) -> Option<usize> {
    usize::try_from(be_i32(header.get(20 + 4 * index..)?)?).ok()
}

impl Zone {
    /// UTC.
    #[must_use]
    pub fn utc() -> Self {
        Self { transitions: Vec::new(), kinds: Vec::new(), types: vec![(0, false)], footer: None }
    }

    /// A `TZif` file's zone (None: not one).
    #[must_use]
    pub fn from_tzif(data: &[u8]) -> Option<Self> {
        if data.get(..4)? != MAGIC {
            return None;
        }
        let version = *data.get(4)?;
        let (header, wide) = if version >= b'2' {
            let v1 = data.get(..HEADER)?;
            let skip = count(v1, 3)? * 5
                + count(v1, 4)? * 6
                + count(v1, 5)?
                + count(v1, 2)? * 8
                + count(v1, 1)?
                + count(v1, 0)?;
            (HEADER + skip, true)
        } else {
            (0, false)
        };
        let head = data.get(header..header + HEADER)?;
        let (isut, isstd, leaps, times, kinds, chars) =
            (count(head, 0)?, count(head, 1)?, count(head, 2)?, count(head, 3)?, count(head, 4)?, count(head, 5)?);
        let size = if wide { 8 } else { 4 };
        let mut at = header + HEADER;
        let mut transitions = Vec::with_capacity(times);
        for i in 0..times {
            let bytes = data.get(at + i * size..)?;
            transitions.push(if wide { be_i64(bytes)? } else { be_i32(bytes)? });
        }
        at += times * size;
        let after: Vec<usize> = data.get(at..at + times)?.iter().map(|k| usize::from(*k)).collect();
        at += times;
        let mut types = Vec::with_capacity(kinds);
        for i in 0..kinds {
            let entry = data.get(at + i * 6..at + i * 6 + 6)?;
            types.push((be_i32(entry)?, entry[4] != 0));
        }
        at += kinds * 6 + chars + leaps * (size + 4) + isstd + isut;
        if types.is_empty() || after.iter().any(|k| *k >= types.len()) {
            return None;
        }
        let footer = if wide {
            let rest = data.get(at..).unwrap_or_default();
            let text = std::str::from_utf8(rest).ok().and_then(|t| t.strip_prefix('\n')).unwrap_or_default();
            text.split('\n').next().filter(|t| !t.is_empty()).and_then(parse_rule)
        } else {
            None
        };
        Some(Self { transitions, kinds: after, types, footer })
    }

    /// A zone by name or file, as glibc finds `TZ`'s: a path, a name in `TZDIR`, else a POSIX rule (None: none).
    #[must_use]
    pub fn named(name: &str, tzdir: &Path) -> Option<Self> {
        let path = if name.starts_with('/') { PathBuf::from(name) } else { tzdir.join(name) };
        if let Some(zone) = std::fs::read(path).ok().and_then(|data| Self::from_tzif(&data)) {
            return Some(zone);
        }
        parse_rule(name).map(|rule| Self {
            transitions: Vec::new(),
            kinds: Vec::new(),
            types: Vec::new(),
            footer: Some(rule),
        })
    }

    /// This process's zone, from `TZ` (and `TZDIR`) as glibc's `tzset` reads them; UTC when nothing names one.
    #[must_use]
    pub fn local() -> Self {
        let tzdir =
            std::env::var_os("TZDIR").filter(|d| !d.is_empty()).map_or_else(|| PathBuf::from(TZDIR), PathBuf::from);
        let name = match std::env::var("TZ") {
            Err(_) => TZDEFAULT.to_owned(),
            Ok(tz) if tz.is_empty() => "Universal".to_owned(),
            Ok(tz) => tz.strip_prefix(':').unwrap_or(&tz).to_owned(),
        };
        Self::named(&name, &tzdir).unwrap_or_else(Self::utc)
    }

    /// The offset east of UTC at `unix` (seconds since 1970), glibc's `__tzfile_compute`.
    #[must_use]
    pub fn offset(&self, unix: i64) -> i64 {
        if self.types.is_empty() {
            return self.footer.map_or(0, |rule| rule.offset(unix));
        }
        match (self.transitions.first(), self.transitions.last()) {
            (Some(first), Some(last)) if unix >= *first => {
                if unix >= *last
                    && let Some(rule) = self.footer
                {
                    return rule.offset(unix);
                }
                let after = self.transitions.partition_point(|t| *t <= unix);
                self.types[self.kinds[after - 1]].0
            }
            _ => {
                // Before any transition: the first standard time type (or the first type).
                self.types.iter().find(|(_, dst)| !dst).unwrap_or(&self.types[0]).0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_rules_give_glibcs_offsets() {
        let new_york = parse_rule("EST5EDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(new_york.offset(1_783_000_000), -4 * SECONDS_PER_HOUR); // July 2026
        assert_eq!(new_york.offset(1_798_752_600), -5 * SECONDS_PER_HOUR); // December 2026
        let dublin = parse_rule("IST-1GMT0,M10.5.0,M3.5.0/1").unwrap();
        assert_eq!(dublin.offset(1_798_752_600), 0, "winter is Dublin's negative daylight saving");
        assert_eq!(dublin.offset(1_783_000_000), SECONDS_PER_HOUR);
        assert_eq!(parse_rule("<+0530>-5:30").unwrap().offset(0), 19_800);
        assert_eq!(parse_rule("X1"), None, "a name has at least three letters");
        assert_eq!(year_of(0), 1970);
        assert_eq!(year_of(-1), 1969);
        assert_eq!(year_of(253_402_300_799), 9999);
    }
}
