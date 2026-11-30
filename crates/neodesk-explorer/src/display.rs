// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! How items are said, as Settings has it: dates in the chosen format (SET-GEN-02), sizes in binary or decimal units
//! (SET-FLD-13), names with or without their extension (SET-FLD-05), thumbnails or icons (SET-FLD-06). Every window
//! of the one process shows the same settings, and every view reads them here when it shows an item, as Files' views
//! read `UserSettingsService`; [`set`] follows `[explorer]` (`Services`), and the windows show their items again.

use std::cell::Cell;
use std::time::Duration;

use neodesk_core::config::ExplorerConfig;
use neodesk_explorer_core::dates::{DateFormat, Moment};
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::size::SizeUnit;

/// What the settings say about showing an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    /// The date format.
    pub dates: DateFormat,
    /// The size units.
    pub sizes: SizeUnit,
    /// Names with their extension.
    pub extensions: bool,
    /// Thumbnails in place of icons.
    pub thumbnails: bool,
    /// Details' Date modified, Type and Size columns shown (SET-LAY-05).
    pub columns: (bool, bool, bool),
    /// Details' columns as wide as their content (`AutoSizeColumnsInDetailsLayout`).
    pub fit_columns: bool,
}

impl Shown {
    /// What `options` say (Files' defaults where a value is not known: the config rejects those).
    #[must_use]
    pub fn of(options: &ExplorerConfig) -> Self {
        Self {
            dates: match options.date_format.as_str() {
                "system" => DateFormat::System,
                "universal" => DateFormat::Universal,
                _ => DateFormat::Application,
            },
            sizes: if options.size_format == "decimal" { SizeUnit::Decimal } else { SizeUnit::Binary },
            extensions: options.show_file_extensions,
            thumbnails: options.show_thumbnails,
            columns: (options.show_date_column, options.show_type_column, options.show_size_column),
            fit_columns: options.details_auto_size_columns,
        }
    }
}

impl Default for Shown {
    fn default() -> Self {
        Self::of(&ExplorerConfig::default())
    }
}

thread_local! {
    static SHOWN: Cell<Option<Shown>> = const { Cell::new(None) };
}

/// Show items as `options` say from now on.
pub fn set(options: &ExplorerConfig) {
    SHOWN.set(Some(Shown::of(options)));
}

/// What is shown now.
#[must_use]
pub fn now() -> Shown {
    SHOWN.get().unwrap_or_default()
}

/// The size units.
#[must_use]
pub fn size_unit() -> SizeUnit {
    now().sizes
}

/// A date's short label (a column's, a card's), seen at `seen`.
#[must_use]
pub fn date(seen: Moment, moment: Moment) -> String {
    now().dates.short_label(seen, moment)
}

/// When a date's short label says something else, if it ever does.
#[must_use]
pub fn date_changes(seen: Moment, moment: Moment) -> Option<Duration> {
    now().dates.next_change(seen, moment)
}

/// Whether thumbnails are shown.
#[must_use]
pub fn thumbnails() -> bool {
    now().thumbnails
}

/// An item's name as shown (`ListedItem.Name`): a file's without its extension when extensions are not shown,
/// unless that leaves nothing (".bashrc" stays as it is).
#[must_use]
pub fn name(item: &Item) -> String {
    name_of(&item.name, item.is_dir, now().extensions)
}

fn name_of(name: &str, is_dir: bool, extensions: bool) -> String {
    if is_dir || extensions {
        return name.to_owned();
    }
    // .NET's Path.GetFileNameWithoutExtension: up to the last dot
    match name.rfind('.') {
        Some(at) if at > 0 => name[..at].to_owned(),
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_their_extension_as_files_names_do() {
        assert_eq!(name_of("report.txt", false, false), "report");
        assert_eq!(name_of("archive.tar.gz", false, false), "archive.tar");
        assert_eq!(name_of(".bashrc", false, false), ".bashrc", "nothing would be left");
        assert_eq!(name_of("notes", false, false), "notes");
        assert_eq!(name_of("photos.2026", true, false), "photos.2026", "a folder keeps its name");
        assert_eq!(name_of("report.txt", false, true), "report.txt");
    }

    #[test]
    fn the_options_say_how_items_are_shown() {
        let defaults = Shown::default();
        assert_eq!(defaults.dates, DateFormat::Application);
        assert_eq!(defaults.sizes, SizeUnit::Binary);
        assert!(defaults.extensions && defaults.thumbnails, "both shown by default");
        let chosen = ExplorerConfig {
            date_format: "universal".to_owned(),
            size_format: "decimal".to_owned(),
            show_file_extensions: false,
            show_thumbnails: false,
            ..ExplorerConfig::default()
        };
        set(&chosen);
        let shown = now();
        assert_eq!((shown.dates, shown.sizes), (DateFormat::Universal, SizeUnit::Decimal));
        assert!(!shown.extensions && !shown.thumbnails);
        assert_eq!(shown.columns, (true, true, true), "Date, Type and Size are shown");
        set(&ExplorerConfig::default());
        assert_eq!(now(), defaults);
    }
}
