// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Collection/GroupingHelper.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Services/DateTimeFormatter/AbstractDateTimeFormatter.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/GroupByDateUnit.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/PathNormalization.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Strings/en-US/Resources.resw (MIT)

//! How Files groups a folder's items: by size into Tiny … Huge, by the first letter of the name, by type, by the
//! folder an item is in, and by date into Today, Yesterday, Earlier this week … (`GroupingHelper`,
//! `AbstractDateTimeFormatter.ToTimeSpanLabel`). Keys decide which group an item is in; a group's sort index
//! decides where the group goes.

use crate::calendar::{Date, LocalTime};
use crate::culture;
use crate::size;

/// The unit dates are grouped by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupByDateUnit {
    /// Group items by year.
    Year,
    /// Group items by month.
    Month,
    /// Group items by day.
    Day,
}

/// Files' size groups, largest first: (more than this many bytes, its name, its bound as written).
const SIZE_GROUPS: [(i64, &str, &str); 5] = [
    (5_000_000_000, "Huge", "5 GiB"),
    (1_000_000_000, "Very large", "1 GiB"),
    (128_000_000, "Large", "128 MiB"),
    (1_000_000, "Medium", "1 MiB"),
    (16_000, "Small", "16 KiB"),
];
const TINY: &str = "Tiny";
const NO_BYTES: &str = "0 B";
const NO_EXTENSION: &str = " ";
const SEPARATOR: char = '/';
const BACKSLASH: char = '\\';

/// A size group: its key, name, range and sort index (`GetGroupSizeInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeGroup {
    /// The key items are grouped by (the group's lower bound in bytes).
    pub key: String,
    /// The group's name ("Medium").
    pub text: &'static str,
    /// The sizes it holds ("1 MiB - 128 MiB").
    pub range: String,
    /// Where the group sorts (Tiny 0 … Huge 5).
    pub index: usize,
}

/// The size group of an item of `size` bytes.
#[must_use]
pub fn size_group(size: i64) -> SizeGroup {
    let mut last_size = "";
    for (i, (bound, text, size_text)) in SIZE_GROUPS.iter().enumerate() {
        if size > *bound {
            let range = if i > 0 {
                format!(
                    "{} - {}",
                    size::convert_size_abbreviation(size_text),
                    size::convert_size_abbreviation(SIZE_GROUPS[i - 1].2)
                )
            } else {
                format!("{} +", size::convert_size_abbreviation(size_text))
            };
            return SizeGroup { key: bound.to_string(), text, range, index: SIZE_GROUPS.len() - i };
        }
        last_size = size_text;
    }
    SizeGroup {
        key: "0".to_owned(),
        text: TINY,
        range: format!(
            "{} - {}",
            size::convert_size_abbreviation(NO_BYTES),
            size::convert_size_abbreviation(last_size)
        ),
        index: 0,
    }
}

/// The key a file of `size` bytes is grouped by when grouping by size (`GetGroupSizeKey`).
#[must_use]
pub fn size_key(size: i64) -> String {
    SIZE_GROUPS
        .iter()
        .find(|(bound, _, _)| size > *bound)
        .map_or_else(|| "0".to_owned(), |(bound, _, _)| bound.to_string())
}

/// The key an item is grouped by when grouping by name: its first character in capitals.
///
/// Files takes the first UTF-16 code unit; for a name starting with a character outside the Basic Multilingual
/// Plane (an emoji) that is half a character, which cannot be shown. File Explorer takes the whole character.
#[must_use]
pub fn name_key(name: &str) -> String {
    name.chars().next().map(culture::to_upper_invariant).map(String::from).unwrap_or_default()
}

/// The key an item is grouped by when grouping by type: a folder's type name, otherwise the extension in small
/// letters (a space for none).
#[must_use]
pub fn type_key(is_folder: bool, is_shortcut: bool, item_type: &str, extension: Option<&str>) -> String {
    if is_folder && !is_shortcut {
        item_type.to_owned()
    } else {
        extension.map_or_else(|| NO_EXTENSION.to_owned(), culture::lower_invariant)
    }
}

/// `PathNormalization.TrimPath`: the path without trailing separators.
#[must_use]
pub fn trim_path(path: &str) -> &str {
    path.trim_end_matches(SEPARATOR)
}

/// `PathNormalization.GetParentDir`: everything before the last `/` (or, in a path without one, the last `\`).
#[must_use]
pub fn parent_dir(path: &str) -> &str {
    let index = if path.contains(SEPARATOR) { path.rfind(SEPARATOR) } else { path.rfind(BACKSLASH) };
    &path[..index.unwrap_or(path.len())]
}

/// The key an item is grouped by when grouping by folder (libraries): the folder its path is in.
#[must_use]
pub fn folder_key(path: &str) -> &str {
    parent_dir(trim_path(path))
}

/// A date group: its name, Segoe Fluent Icons glyph and sort index (`ITimeSpanLabel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeSpanLabel {
    /// The group's name ("Last week", "November 2026").
    pub text: String,
    /// The glyph Files shows by it.
    pub glyph: &'static str,
    /// Where the group sorts (later groups higher).
    pub index: i64,
}

fn label(text: impl Into<String>, glyph: &'static str, index: i64) -> TimeSpanLabel {
    TimeSpanLabel { text: text.into(), glyph, index }
}

fn date_index(date: Date) -> i64 {
    i64::from(date.year) * 10_000 + i64::from(date.month) * 100 + i64::from(date.day)
}

/// The date group of an item dated `offset`, seen at `now` (`ToTimeSpanLabel`).
#[must_use]
pub fn time_span_label(now: LocalTime, offset: LocalTime, unit: GroupByDateUnit) -> TimeSpanLabel {
    let today = now.date();
    let time = offset.date();
    let days = now.whole_days_since(offset);
    let last_month = today.add_months(-1);
    if today < time {
        label("Future", "\u{ED28}", 1_000_000_006)
    } else if today == time {
        label("Today", "\u{E8D1}", 1_000_000_005)
    } else if today.add_days(-1) == time {
        label("Yesterday", "\u{E8BF}", 1_000_000_004)
    } else if unit == GroupByDateUnit::Day {
        label(time.long_date(), "\u{E8BF}", date_index(time))
    } else if days <= 7 && today.week_of_year_first_full_week() == time.week_of_year_first_full_week() {
        label("Earlier this week", "\u{E8C0}", 1_000_000_003)
    } else if days <= 14 && today.add_days(-7).week_of_year_first_full_week() == time.week_of_year_first_full_week() {
        label("Last week", "\u{E8C0}", 1_000_000_002)
    } else if today.year == time.year && today.month == time.month {
        label("Earlier this month", "\u{E787}", 1_000_000_001)
    } else if last_month.year == time.year && last_month.month == time.month {
        label("Last month", "\u{E787}", 1_000_000_000)
    } else if unit == GroupByDateUnit::Month {
        label(time.year_month(), "\u{E787}", date_index(Date { day: 0, ..time }))
    } else if today.year == time.year {
        label("Earlier this year", "\u{EC92}", 10_000_001)
    } else if today.add_years(-1).year == time.year {
        label("Last year", "\u{EC92}", 10_000_000)
    } else {
        label(format!("Year {}", time.year), "\u{EC92}", i64::from(time.year))
    }
}

#[cfg(test)]
mod tests {
    use super::{GroupByDateUnit, folder_key, name_key, size_group, size_key, time_span_label, type_key};
    use crate::calendar::LocalTime;

    const MONDAY_NOON: i64 = 1_795_392_000 + 12 * 3600; // 2026-11-23 12:00 UTC

    fn at(seconds: i64) -> LocalTime {
        LocalTime { unix_seconds: seconds, utc_offset_seconds: 0 }
    }

    #[test]
    fn sizes_fall_into_files_groups() {
        assert_eq!(size_group(16_000).text, "Tiny");
        assert_eq!(size_group(16_001).range, "16 KiB - 1 MiB");
        assert_eq!(size_group(5_000_000_001).range, "5 GiB +");
        assert_eq!(size_group(0).range, "0 B - 16 KiB");
        assert_eq!(size_key(1_000_001), "1000000");
    }

    #[test]
    fn keys_are_files_keys() {
        assert_eq!(name_key("éclair"), "É");
        assert_eq!(name_key(""), "");
        assert_eq!(type_key(false, false, "Text Document", Some(".TXT")), ".txt");
        assert_eq!(type_key(false, false, "File", None), " ");
        assert_eq!(type_key(true, false, "File folder", None), "File folder");
        assert_eq!(folder_key("/home/user/folder//"), "/home/user");
    }

    #[test]
    fn dates_group_relative_to_now() {
        let label = |seconds_ago: i64, unit| time_span_label(at(MONDAY_NOON), at(MONDAY_NOON - seconds_ago), unit).text;
        assert_eq!(label(3600, GroupByDateUnit::Year), "Today");
        assert_eq!(label(86_400, GroupByDateUnit::Year), "Yesterday");
        assert_eq!(label(2 * 86_400, GroupByDateUnit::Year), "Last week"); // Saturday, before Sunday's new week
        assert_eq!(label(2 * 86_400, GroupByDateUnit::Day), "Saturday, November 21, 2026");
        assert_eq!(label(-86_400, GroupByDateUnit::Year), "Future");
        assert_eq!(label(400 * 86_400, GroupByDateUnit::Month), "October 2025");
    }
}
