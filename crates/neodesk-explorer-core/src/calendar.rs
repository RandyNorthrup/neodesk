// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Gregorian calendar arithmetic Files gets from .NET's `DateTime`, as its date groups use it: dates and
//! clock times, adding days, months and years (a month or year later on a day that month lacks is its last day),
//! the week of the year (`CalendarWeekRule.FirstFullWeek`, weeks starting on Sunday as in English) and the English
//! long date ("D": "Monday, November 23, 2026") and year-month ("Y": "November 2026") patterns.

const SECONDS_PER_DAY: i64 = 86_400;
const DAYS_PER_WEEK: i64 = 7;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
/// 1970-01-01 was a Thursday (Sunday = 0).
const EPOCH_WEEKDAY: i64 = 4;

/// A moment and the local time zone's offset from UTC at it (what `DateTimeOffset.ToLocalTime()` gives).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    /// Seconds since 1970-01-01 00:00 UTC.
    pub unix_seconds: i64,
    /// The local offset from UTC at that moment, in seconds.
    pub utc_offset_seconds: i32,
}

impl LocalTime {
    /// The local calendar date.
    #[must_use]
    pub fn date(self) -> Date {
        Date::from_days((self.unix_seconds + i64::from(self.utc_offset_seconds)).div_euclid(SECONDS_PER_DAY))
    }

    /// The whole days from `earlier` to this moment, toward zero (.NET's `TimeSpan.Days`).
    #[must_use]
    pub fn whole_days_since(self, earlier: Self) -> i64 {
        (self.unix_seconds - earlier.unix_seconds) / SECONDS_PER_DAY
    }
}

/// A Gregorian calendar date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    /// The year.
    pub year: i32,
    /// The month, 1 to 12.
    pub month: u8,
    /// The day of the month, from 1.
    pub day: u8,
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    /// The date `days` days after 1970-01-01 (Howard Hinnant's civil-from-days).
    #[must_use]
    pub fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Self {
            year: i32::try_from(year).unwrap_or(i32::MAX),
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
        }
    }

    /// Days since 1970-01-01 (days-from-civil).
    #[must_use]
    pub fn days(self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let yoe = year.rem_euclid(400);
        let month = i64::from(self.month);
        let mp = if month > 2 { month - 3 } else { month + 9 };
        let doy = (153 * mp + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The date `days` days later (earlier when negative).
    #[must_use]
    pub fn add_days(self, days: i64) -> Self {
        Self::from_days(self.days() + days)
    }

    /// The same day `months` months later, or that month's last day (.NET's `AddMonths`).
    #[must_use]
    pub fn add_months(self, months: i32) -> Self {
        let index = self.year * 12 + i32::from(self.month) - 1 + months;
        let (year, month) = (index.div_euclid(12), u8::try_from(index.rem_euclid(12) + 1).unwrap_or(1));
        Self { year, month, day: self.day.min(days_in_month(year, month)) }
    }

    /// The same day `years` years later, or February's last day (.NET's `AddYears`).
    #[must_use]
    pub fn add_years(self, years: i32) -> Self {
        self.add_months(years * 12)
    }

    /// The day of the week, Sunday = 0.
    #[must_use]
    pub fn weekday(self) -> usize {
        usize::try_from((self.days() + EPOCH_WEEKDAY).rem_euclid(DAYS_PER_WEEK)).unwrap_or(0)
    }

    /// The day of the year, from 1.
    #[must_use]
    pub fn day_of_year(self) -> i64 {
        self.days() - Self { year: self.year, month: 1, day: 1 }.days() + 1
    }

    /// .NET's `GregorianCalendar.GetWeekOfYear(date, CalendarWeekRule.FirstFullWeek, DayOfWeek.Sunday)`: week 1
    /// is the first week of the year all of whose days are in it; the days before it are in the previous year's
    /// last week.
    #[must_use]
    pub fn week_of_year_first_full_week(self) -> i64 {
        const FULL_DAYS: i64 = 7;
        const FIRST_DAY_OF_WEEK: i64 = 0;
        let day_of_year = self.day_of_year() - 1; // 1 January is day 0
        let day_for_january_first = i64::try_from(self.weekday()).unwrap_or(0) - day_of_year % DAYS_PER_WEEK;
        let mut offset = (FIRST_DAY_OF_WEEK - day_for_january_first + 2 * DAYS_PER_WEEK) % DAYS_PER_WEEK;
        if offset != 0 && offset >= FULL_DAYS {
            offset -= DAYS_PER_WEEK;
        }
        let day = day_of_year - offset;
        if day >= 0 {
            return day / DAYS_PER_WEEK + 1;
        }
        // In the last week of the previous year.
        self.add_days(-(day_of_year + 1)).week_of_year_first_full_week()
    }

    fn month_name(self) -> &'static str {
        MONTHS[usize::from(self.month.clamp(1, 12)) - 1]
    }

    /// English "D": "Monday, November 23, 2026".
    #[must_use]
    pub fn long_date(self) -> String {
        format!("{}, {} {}, {:04}", WEEKDAYS[self.weekday()], self.month_name(), self.day, self.year)
    }

    /// English "Y": "November 2026".
    #[must_use]
    pub fn year_month(self) -> String {
        format!("{} {:04}", self.month_name(), self.year)
    }
}

#[cfg(test)]
mod tests {
    use super::{Date, LocalTime};

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date { year, month, day }
    }

    #[test]
    fn days_round_trip_and_weekdays_are_right() {
        for days in [-800_000, -1, 0, 1, 19_000, 20_415, 2_000_000] {
            assert_eq!(Date::from_days(days).days(), days);
        }
        assert_eq!(Date::from_days(0), date(1970, 1, 1));
        assert_eq!(date(2026, 11, 23).weekday(), 1); // a Monday
        assert_eq!(date(2026, 11, 23).long_date(), "Monday, November 23, 2026");
        assert_eq!(date(2026, 11, 23).year_month(), "November 2026");
    }

    #[test]
    fn months_and_years_end_on_the_last_day_when_the_day_is_missing() {
        assert_eq!(date(2026, 3, 31).add_months(-1), date(2026, 2, 28));
        assert_eq!(date(2024, 2, 29).add_years(-1), date(2023, 2, 28));
        assert_eq!(date(2027, 1, 15).add_months(-1), date(2026, 12, 15));
    }

    #[test]
    fn the_first_full_week_is_week_one() {
        // 2027 starts on a Friday: 1 and 2 January belong to 2026's last week, Sunday 3 January starts week 1.
        assert_eq!(date(2027, 1, 3).week_of_year_first_full_week(), 1);
        assert_eq!(date(2027, 1, 2).week_of_year_first_full_week(), date(2026, 12, 31).week_of_year_first_full_week());
        assert_eq!(date(2026, 1, 4).week_of_year_first_full_week(), 1);
    }

    #[test]
    fn local_dates_follow_the_offset() {
        let late = LocalTime { unix_seconds: 1_795_392_000 - 1, utc_offset_seconds: 0 };
        assert_eq!(late.date(), date(2026, 11, 22));
        let east = LocalTime { unix_seconds: 1_795_392_000 - 1, utc_offset_seconds: 3600 };
        assert_eq!(east.date(), date(2026, 11, 23));
        assert_eq!(east.whole_days_since(LocalTime { unix_seconds: 1_795_392_000 - 86_401, utc_offset_seconds: 0 }), 1);
    }
}
