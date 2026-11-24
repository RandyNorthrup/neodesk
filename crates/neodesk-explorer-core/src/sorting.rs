// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2018 Mohammad Babayi
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Collection/SortingHelper.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/NaturalStringComparer.cs (MIT)

//! The order a folder's items are listed in, as Files' `SortingHelper.OrderFileList` gives it: folders first (or
//! files first, or mixed), then by the chosen column in the chosen direction, then by name, with items that compare
//! equal kept in the order they came in (LINQ's `OrderBy` is a stable sort, in both directions).
//!
//! [`order`] returns the order as indices into the items, so a list model permutes its rows instead of moving
//! them. Every key is computed once per item: names through [`NameKeys`] (Files' natural comparison with each
//! character's place in the culture order looked up instead of collated per comparison), the text columns through
//! ICU sort keys ([`culture::sort_key`]). Dates are microseconds since the Unix epoch (GIO's file times); a folder's
//! size is 0 unless its size was calculated, as in Files' enumerators.
//!
//! `tests/conformance/files_sort_cases.json`, written by running `OrderFileList` under .NET, holds this to Files.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::culture;
use crate::options::{SortDirection, SortOption};

/// What [`order`] reads of an item: the fields `SortingHelper` reads of Files' `ListedItem`.
pub trait Sortable {
    /// The name shown (`Name`).
    fn name(&self) -> &str;
    /// A file, a shortcut or an archive (Files sorts these after folders, or before them with "files first").
    fn is_file_like(&self) -> bool;
    /// Date modified, microseconds since the Unix epoch.
    fn date_modified(&self) -> i64;
    /// Date created, microseconds since the Unix epoch.
    fn date_created(&self) -> i64;
    /// The type shown in the Type column (`ItemType`).
    fn item_type(&self) -> &str;
    /// The size in bytes (`FileSizeBytes`; 0 for a folder whose size is not calculated).
    fn size(&self) -> i64;
    /// The full path (`ItemPath`).
    fn path(&self) -> &str;
    /// The folder a Recycle Bin item was deleted from; None for an item outside the Recycle Bin.
    fn original_folder(&self) -> Option<&str>;
    /// When a Recycle Bin item was deleted, microseconds since the Unix epoch; None outside the Recycle Bin.
    fn date_deleted(&self) -> Option<i64>;
    /// The item's first tag, if it has tags.
    fn first_tag(&self) -> Option<&str>;
}

/// How a folder is sorted (Files' layout preferences).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSettings {
    /// The column.
    pub option: SortOption,
    /// Ascending or descending.
    pub direction: SortDirection,
    /// Folders and files mixed ("sort folders alongside files").
    pub alongside: bool,
    /// Files before folders (when not mixed).
    pub files_first: bool,
}

/// The items' order under `settings`: `order[k]` is the index of the item shown in place `k`.
#[must_use]
pub fn order<T: Sortable>(items: &[T], settings: SortSettings) -> Vec<usize> {
    let names = NameKeys::new(items.iter().map(Sortable::name));
    // PrioritizeFilesOrFolders: false sorts first.
    let late: Vec<bool> = items.iter().map(|item| item.is_file_like() ^ settings.files_first).collect();
    let key = ColumnKeys::new(items, settings.option);
    let descending = settings.direction == SortDirection::Descending;
    let directed = |ordering: Ordering| if descending { ordering.reverse() } else { ordering };
    let mut indices: Vec<usize> = (0..items.len()).collect();
    indices.sort_by(|&a, &b| {
        let mut ordering = if settings.alongside { Ordering::Equal } else { late[a].cmp(&late[b]) };
        if let ColumnKeys::Tag(tags) = &key {
            // Untagged items (no tag, or an empty one) last, in either direction.
            let untagged = |i: usize| tags[i].as_ref().is_none_or(|(empty, _)| *empty);
            ordering = ordering.then_with(|| untagged(a).cmp(&untagged(b)));
        }
        ordering = ordering.then_with(|| directed(key.compare(&names, a, b)));
        if settings.option != SortOption::Name {
            ordering = ordering.then_with(|| directed(names.compare(a, b)));
        }
        ordering
    });
    indices
}

/// Each item's value in the sorted column, computed once.
enum ColumnKeys {
    /// Names, in Files' natural order.
    Name,
    /// Numbers (dates, sizes).
    Number(Vec<i64>),
    /// A number only Recycle Bin items have (null before any value, as .NET's default comparer puts it).
    OptionalNumber(Vec<Option<i64>>),
    /// Text in .NET's culture order (`Comparer<object>.Default` on strings).
    Text(Vec<Vec<u8>>),
    /// Text only Recycle Bin items have.
    OptionalText(Vec<Option<Vec<u8>>>),
    /// The first tag: whether it is empty, and its text; None for an item without tags.
    Tag(Vec<Option<(bool, Vec<u8>)>>),
}

fn text_key(text: &str) -> Vec<u8> {
    culture::sort_key(&text.encode_utf16().collect::<Vec<_>>())
}

impl ColumnKeys {
    fn new<T: Sortable>(items: &[T], option: SortOption) -> Self {
        let texts = |text: fn(&T) -> &str| Self::Text(items.iter().map(|item| text_key(text(item))).collect());
        match option {
            SortOption::Name => Self::Name,
            SortOption::DateModified => Self::Number(items.iter().map(Sortable::date_modified).collect()),
            SortOption::DateCreated => Self::Number(items.iter().map(Sortable::date_created).collect()),
            SortOption::Size => Self::Number(items.iter().map(Sortable::size).collect()),
            SortOption::FileType => texts(T::item_type),
            SortOption::Path => texts(T::path),
            // No sync app reports a status yet (VIEW-15 is Phase 4): every item has Files' empty status, so the
            // order falls to the names.
            SortOption::SyncStatus => Self::Number(vec![0; items.len()]),
            // A property sort without a property: Files' sort function falls back to the name, compared as text.
            SortOption::Property => texts(T::name),
            SortOption::OriginalFolder => {
                Self::OptionalText(items.iter().map(|item| item.original_folder().map(text_key)).collect())
            }
            SortOption::DateDeleted => Self::OptionalNumber(items.iter().map(Sortable::date_deleted).collect()),
            SortOption::FileTag => Self::Tag(
                items.iter().map(|item| item.first_tag().map(|tag| (tag.is_empty(), text_key(tag)))).collect(),
            ),
        }
    }

    fn compare(&self, names: &NameKeys, a: usize, b: usize) -> Ordering {
        match self {
            Self::Name => names.compare(a, b),
            Self::Number(values) => values[a].cmp(&values[b]),
            Self::OptionalNumber(values) => values[a].cmp(&values[b]),
            Self::Text(values) => values[a].cmp(&values[b]),
            Self::OptionalText(values) => values[a].cmp(&values[b]),
            Self::Tag(values) => values[a].as_ref().map(|(_, key)| key).cmp(&values[b].as_ref().map(|(_, key)| key)),
        }
    }
}

const DOT: u16 = b'.' as u16;
const HYPHEN: u16 = b'-' as u16;
const UNDERSCORE: u16 = b'_' as u16;
const ZERO: u16 = b'0' as u16;
const DIGIT: u8 = 1;
const LETTER_OR_DIGIT: u8 = 2;

/// One name made ready for comparing: its UTF-16 code units, each unit's place in the culture order (case
/// ignored) and character class, and where its extension starts with that extension's place.
struct NameKey {
    units: Vec<u16>,
    ranks: Vec<u32>,
    classes: Vec<u8>,
    extension: Option<(usize, u32)>,
}

/// Names compared as Files' `NaturalStringComparer` compares them ([`crate::natural::compare`]), with the culture
/// comparisons made once per distinct character and extension instead of once per comparison.
pub struct NameKeys {
    keys: Vec<NameKey>,
}

/// Places in the order `compare` gives `values`, equal values sharing a place.
fn ranks<V: Clone + Eq + std::hash::Hash>(values: Vec<V>, compare: impl Fn(&V, &V) -> Ordering) -> HashMap<V, u32> {
    let mut distinct = values;
    distinct.sort_by(&compare);
    let mut places = HashMap::with_capacity(distinct.len());
    let mut place = 0u32;
    for (i, value) in distinct.iter().enumerate() {
        if i > 0 && compare(&distinct[i - 1], value) != Ordering::Equal {
            place += 1;
        }
        places.insert(value.clone(), place);
    }
    places
}

impl NameKeys {
    /// Prepare `names` (in item order) for [`NameKeys::compare`].
    pub fn new<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        let encoded: Vec<Vec<u16>> = names.map(|name| name.encode_utf16().collect()).collect();
        let mut units: Vec<u16> = encoded.iter().flatten().copied().collect();
        units.sort_unstable();
        units.dedup();
        let unit_place = ranks(units, |a, b| culture::compare_ignore_case(&[*a], &[*b]));
        let mut extensions: Vec<Vec<u16>> =
            encoded.iter().filter_map(|name| extension_position(name).map(|at| name[at..].to_vec())).collect();
        extensions.sort_unstable();
        extensions.dedup();
        let extension_place = ranks(extensions, |a, b| culture::compare_ignore_case(a, b));
        let keys = encoded
            .into_iter()
            .map(|units| {
                let ranks = units.iter().map(|unit| unit_place.get(unit).copied().unwrap_or(0)).collect();
                let classes = units
                    .iter()
                    .map(|&unit| {
                        (u8::from(culture::is_digit(unit)) * DIGIT)
                            | (u8::from(culture::is_letter_or_digit(unit)) * LETTER_OR_DIGIT)
                    })
                    .collect();
                let extension =
                    extension_position(&units).map(|at| (at, extension_place.get(&units[at..]).copied().unwrap_or(0)));
                NameKey { units, ranks, classes, extension }
            })
            .collect();
        Self { keys }
    }

    /// The name of item `a` against that of item `b` in Files' natural order.
    #[must_use]
    pub fn compare(&self, a: usize, b: usize) -> Ordering {
        let (x, y) = (&self.keys[a], &self.keys[b]);
        // Handle file extensions specially: if both have extensions, compare the names first.
        if let (Some((x_ext, x_place)), Some((y_ext, y_place))) = (x.extension, y.extension) {
            let name = compare_without_extension(Span::of(x, x_ext), Span::of(y, y_ext));
            if name != Ordering::Equal {
                return name;
            }
            // If names match, compare extensions.
            return x_place.cmp(&y_place);
        }
        compare_without_extension(Span::of(x, x.units.len()), Span::of(y, y.units.len()))
    }
}

/// Part of a prepared name: its units with their places and classes.
#[derive(Clone, Copy)]
struct Span<'a> {
    units: &'a [u16],
    ranks: &'a [u32],
    classes: &'a [u8],
}

impl<'a> Span<'a> {
    fn of(key: &'a NameKey, end: usize) -> Self {
        Self { units: &key.units[..end], ranks: &key.ranks[..end], classes: &key.classes[..end] }
    }

    fn len(&self) -> usize {
        self.units.len()
    }

    fn from(&self, start: usize) -> Self {
        Self { units: &self.units[start..], ranks: &self.ranks[start..], classes: &self.classes[start..] }
    }

    fn is_digit(&self, index: usize) -> bool {
        self.classes[index] & DIGIT != 0
    }

    fn is_letter_or_digit(&self, index: usize) -> bool {
        self.classes[index] & LETTER_OR_DIGIT != 0
    }

    /// A `-` or `_` with a letter or digit on each side it has (one at the ends).
    fn is_ignorable_separator(&self, index: usize) -> bool {
        if self.units[index] != HYPHEN && self.units[index] != UNDERSCORE {
            return false;
        }
        if index == 0 {
            return self.len() > 1 && self.is_letter_or_digit(index + 1);
        }
        if index == self.len() - 1 {
            return self.len() > 1 && self.is_letter_or_digit(index - 1);
        }
        self.is_letter_or_digit(index - 1) && self.is_letter_or_digit(index + 1)
    }

    /// Where the run of digits this span starts with ends.
    fn number_end(&self) -> usize {
        (0..self.len()).find(|&i| !self.is_digit(i)).unwrap_or(self.len())
    }
}

fn compare_without_extension(mut x: Span<'_>, mut y: Span<'_>) -> Ordering {
    let mut length = x.len().min(y.len());
    let mut i = 0;
    while i < length {
        while i < x.len() && i < y.len() && x.is_ignorable_separator(i) && y.is_ignorable_separator(i) {
            i += 1;
        }
        if i >= x.len() || i >= y.len() {
            break;
        }
        if x.is_digit(i) && y.is_digit(i) {
            let (x_rest, y_rest) = (x.from(i), y.from(i));
            let (x_end, y_end) = (x_rest.number_end(), y_rest.number_end());
            let by_value = compare_number_values(&x_rest.units[..x_end], &y_rest.units[..y_end]);
            if by_value != Ordering::Equal {
                return by_value;
            }
            // Go on after the numbers, from the start of what follows them.
            x = x_rest.from(x_end);
            y = y_rest.from(y_end);
            length = x.len().min(y.len());
            i = 0;
            continue;
        }
        // Identical characters always compare equal; skip the culture-aware comparison.
        if x.units[i] != y.units[i] {
            let by_character = x.ranks[i].cmp(&y.ranks[i]);
            if by_character != Ordering::Equal {
                return by_character;
            }
        }
        i += 1;
    }
    x.len().cmp(&y.len())
}

/// The last dot that is not the first character.
fn extension_position(text: &[u16]) -> Option<usize> {
    (1..text.len()).rev().find(|&i| text[i] == DOT)
}

fn compare_number_values(first: &[u16], second: &[u16]) -> Ordering {
    let trimmed_first = trim_leading_zeros(first);
    let trimmed_second = trim_leading_zeros(second);
    let by_length = trimmed_first.len().cmp(&trimmed_second.len());
    if by_length != Ordering::Equal {
        return by_length;
    }
    let by_digits = trimmed_first.cmp(trimmed_second);
    if by_digits != Ordering::Equal || first.len() == second.len() {
        return by_digits;
    }
    // The same value: the one with more leading zeros first ("033" before "33").
    if second.len() < first.len() { Ordering::Less } else { Ordering::Greater }
}

fn trim_leading_zeros(digits: &[u16]) -> &[u16] {
    let start = digits.iter().position(|&unit| unit != ZERO).unwrap_or(digits.len());
    &digits[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::natural;

    struct Item {
        name: &'static str,
        folder: bool,
        modified: i64,
    }

    impl Sortable for Item {
        fn name(&self) -> &str {
            self.name
        }
        fn is_file_like(&self) -> bool {
            !self.folder
        }
        fn date_modified(&self) -> i64 {
            self.modified
        }
        fn date_created(&self) -> i64 {
            0
        }
        fn item_type(&self) -> &str {
            &self.name[..0] // no type: these tests do not sort by type
        }
        fn size(&self) -> i64 {
            0
        }
        fn path(&self) -> &str {
            self.name
        }
        fn original_folder(&self) -> Option<&str> {
            None
        }
        fn date_deleted(&self) -> Option<i64> {
            None
        }
        fn first_tag(&self) -> Option<&str> {
            None
        }
    }

    fn settings(option: SortOption, direction: SortDirection) -> SortSettings {
        SortSettings { option, direction, alongside: false, files_first: false }
    }

    fn named(items: &[Item], order: &[usize]) -> Vec<&'static str> {
        order.iter().map(|&i| items[i].name).collect()
    }

    #[test]
    fn folders_come_first_then_names_in_natural_order() {
        let items = [
            Item { name: "file10", folder: false, modified: 0 },
            Item { name: "file2", folder: false, modified: 0 },
            Item { name: "Zed", folder: true, modified: 0 },
            Item { name: "alpha", folder: true, modified: 0 },
        ];
        let ascending = order(&items, settings(SortOption::Name, SortDirection::Ascending));
        assert_eq!(named(&items, &ascending), ["alpha", "Zed", "file2", "file10"]);
        let descending = order(&items, settings(SortOption::Name, SortDirection::Descending));
        assert_eq!(named(&items, &descending), ["Zed", "alpha", "file10", "file2"]);
        let files_first = SortSettings { files_first: true, ..settings(SortOption::Name, SortDirection::Ascending) };
        assert_eq!(named(&items, &order(&items, files_first)), ["file2", "file10", "alpha", "Zed"]);
    }

    #[test]
    fn equal_keys_keep_their_order_and_other_columns_fall_back_to_names() {
        let items = [
            Item { name: "b", folder: false, modified: 5 },
            Item { name: "B", folder: false, modified: 5 },
            Item { name: "a", folder: false, modified: 5 },
            Item { name: "c", folder: false, modified: 1 },
        ];
        let by_date = order(&items, settings(SortOption::DateModified, SortDirection::Ascending));
        assert_eq!(named(&items, &by_date), ["c", "a", "b", "B"]);
        let by_date = order(&items, settings(SortOption::DateModified, SortDirection::Descending));
        assert_eq!(named(&items, &by_date), ["b", "B", "a", "c"]);
    }

    #[test]
    fn prepared_names_compare_as_the_natural_comparer() {
        let names =
            ["file10.txt", "file2.TXT", "File2.txt", "a-b", "a_b", "ab", "033", "33", "x.tar.gz", ".bashrc", ""];
        let keys = NameKeys::new(names.iter().copied());
        for (a, x) in names.iter().enumerate() {
            for (b, y) in names.iter().enumerate() {
                assert_eq!(keys.compare(a, b), natural::compare(x, y), "{x:?} vs {y:?}");
            }
        }
    }
}
