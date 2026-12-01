// SPDX-License-Identifier: MPL-2.0
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was
// not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Translated from files-community/Files 802ee68: src/Files.App/Data/Items/DetailsLayoutColumnDefinitions.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Items/DetailsLayoutColumnOrder.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Items/DetailsLayoutColumnItem.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Models/ColumnsViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Layouts/DetailsLayoutPage.xaml.cs (MIT)

//! Details' columns (COL-03): which are shown, how wide each is and in what order, as Files' `ColumnsViewModel` keeps
//! them for each folder and as Settings' defaults; the rule "Size all columns to fit" and a double click on a divider
//! fit a column by (`ResizeColumnToFit`).
//!
//! Only the columns File Explorer has are here (Files' Icon column is part of the Name column in the port, Tags,
//! Date created, Sync status and the Git columns are other rows).

use crate::options::SortOption;

/// A Details column (`DetailsLayoutColumnIds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnId {
    /// `System.ItemNameDisplay`.
    Name,
    /// `System.ItemPathDisplay` (search results).
    Path,
    /// `System.Recycle.DeletedFrom` (the Recycle Bin).
    OriginalPath,
    /// `System.Recycle.DateDeleted` (the Recycle Bin).
    DateDeleted,
    /// `System.DateModified`.
    DateModified,
    /// `System.ItemTypeText`.
    Type,
    /// `System.Size`.
    Size,
}

/// How many columns there are.
pub const COUNT: usize = 7;

/// The columns in Files' default display order (`DetailsLayoutColumnDefinitions.BuiltIn`).
pub const BUILT_IN: [ColumnId; COUNT] = [
    ColumnId::Name,
    ColumnId::Path,
    ColumnId::OriginalPath,
    ColumnId::DateDeleted,
    ColumnId::DateModified,
    ColumnId::Type,
    ColumnId::Size,
];

/// The least width of a column (`DetailsLayoutColumnDefinition.MinWidth`).
pub const MIN_WIDTH: i32 = 50;
/// The most width of a column (`MaxWidth`), unless its definition says otherwise.
const MAX_WIDTH: i32 = 800;
/// Name's `MaxWidth`.
const NAME_MAX_WIDTH: i32 = 1000;
/// Path's and Original path's `MaxWidth`.
const PATH_MAX_WIDTH: i32 = 500;
/// Files' default widths (`DefaultWidth`, which are `LayoutSettingsService`'s too).
const NAME_WIDTH: i32 = 240;
const PATH_WIDTH: i32 = 200;
const DATE_WIDTH: i32 = 200;
const TYPE_WIDTH: i32 = 140;
const SIZE_WIDTH: i32 = 100;

/// `ResizeColumnToFit`: how many of the longest texts the width of a letter is measured from.
pub const FIT_SAMPLES: usize = 5;
/// What the Name column's fitted width gets more ("columnSizeToFit += 20").
const FIT_NAME_EXTRA: f64 = 20.0;
/// "36 to account for `SortIcon` & padding".
const FIT_HEADER_EXTRA: f64 = 36.0;

impl ColumnId {
    /// Its place in [`BUILT_IN`].
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize // declared in BUILT_IN's order
    }

    /// Its name in the settings and the layouts database.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Path => "path",
            Self::OriginalPath => "original_path",
            Self::DateDeleted => "date_deleted",
            Self::DateModified => "date_modified",
            Self::Type => "type",
            Self::Size => "size",
        }
    }

    /// The column called `key`.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        BUILT_IN.into_iter().find(|id| id.key() == key)
    }

    /// Its width at first (`DefaultWidth`).
    #[must_use]
    pub const fn default_width(self) -> i32 {
        match self {
            Self::Name => NAME_WIDTH,
            Self::Path | Self::OriginalPath => PATH_WIDTH,
            Self::DateDeleted | Self::DateModified => DATE_WIDTH,
            Self::Type => TYPE_WIDTH,
            Self::Size => SIZE_WIDTH,
        }
    }

    /// The most it can be widened to (`NormalMaxLength`).
    #[must_use]
    pub const fn max_width(self) -> i32 {
        match self {
            Self::Name => NAME_MAX_WIDTH,
            Self::Path | Self::OriginalPath => PATH_MAX_WIDTH,
            _ => MAX_WIDTH,
        }
    }

    /// Whether it is always shown (`DetailsLayoutColumnOrder.IsRequired`): not in the header's menu.
    #[must_use]
    pub const fn required(self) -> bool {
        matches!(self, Self::Name)
    }

    /// What its header sorts by.
    #[must_use]
    pub const fn sort(self) -> SortOption {
        match self {
            Self::Name => SortOption::Name,
            Self::Path => SortOption::Path,
            Self::OriginalPath => SortOption::OriginalFolder,
            Self::DateDeleted => SortOption::DateDeleted,
            Self::DateModified => SortOption::DateModified,
            Self::Type => SortOption::FileType,
            Self::Size => SortOption::Size,
        }
    }
}

/// Where the items are, which decides the columns a place has (`FilesystemViewModel_PageTypeUpdated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    /// An ordinary folder.
    Folder,
    /// The Recycle Bin.
    RecycleBin,
    /// Search results.
    Search,
}

/// Whether `location` has the column `id` (Files hides the others: `IsHidden`).
#[must_use]
pub const fn available(id: ColumnId, location: Location) -> bool {
    match id {
        ColumnId::OriginalPath | ColumnId::DateDeleted => matches!(location, Location::RecycleBin),
        ColumnId::Path => matches!(location, Location::Search),
        _ => true,
    }
}

/// The columns of a folder (`ColumnsViewModel`): their order, widths (`UserLength`) and whether the user shows each
/// (not `UserCollapsed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnLayout {
    order: [ColumnId; COUNT],
    widths: [i32; COUNT],
    shown: [bool; COUNT],
}

impl Default for ColumnLayout {
    fn default() -> Self {
        Self { order: BUILT_IN, widths: BUILT_IN.map(ColumnId::default_width), shown: [true; COUNT] }
    }
}

impl ColumnLayout {
    /// Columns in the order `saved` (`DetailsLayoutColumnOrder`: unknown and repeated names left out, a column not
    /// named put back at its default place), with `widths` and `shown` by [`ColumnId::index`].
    #[must_use]
    pub fn new(saved: &[ColumnId], widths: [i32; COUNT], shown: [bool; COUNT]) -> Self {
        let mut ids: Vec<ColumnId> = Vec::with_capacity(COUNT);
        for id in saved {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        for (index, id) in BUILT_IN.into_iter().enumerate() {
            if !ids.contains(&id) {
                ids.insert(index.min(ids.len()), id);
            }
        }
        let mut order = BUILT_IN;
        order.copy_from_slice(&ids);
        let mut layout = Self { order, widths, shown };
        for id in BUILT_IN {
            layout.set_width(id, widths[id.index()]);
            if id.required() {
                layout.shown[id.index()] = true;
            }
        }
        layout
    }

    /// The order, every column.
    #[must_use]
    pub const fn order(&self) -> [ColumnId; COUNT] {
        self.order
    }

    /// The width of `id`.
    #[must_use]
    pub const fn width(&self, id: ColumnId) -> i32 {
        self.widths[id.index()]
    }

    /// Make `id` `width` wide, within its limits (`MinLength`, `MaxLength`).
    pub fn set_width(&mut self, id: ColumnId, width: i32) {
        self.widths[id.index()] = width.clamp(MIN_WIDTH, id.max_width());
    }

    /// The widths by [`ColumnId::index`].
    #[must_use]
    pub const fn widths(&self) -> [i32; COUNT] {
        self.widths
    }

    /// Whether the user shows `id`.
    #[must_use]
    pub const fn shown(&self, id: ColumnId) -> bool {
        self.shown[id.index()]
    }

    /// Show or hide `id` (`SetColumnVisibility`; Name cannot be hidden). A column keeps its width while hidden.
    pub fn set_shown(&mut self, id: ColumnId, shown: bool) {
        if !id.required() {
            self.shown[id.index()] = shown;
        }
    }

    /// The columns shown at `location`, in order.
    #[must_use]
    pub fn visible(&self, location: Location) -> Vec<ColumnId> {
        self.order.into_iter().filter(|id| available(*id, location) && self.shown(*id)).collect()
    }

    /// The header menu's columns at `location` (`GetMenuColumnIds`): in order, those it has, Name left out.
    #[must_use]
    pub fn menu(&self, location: Location) -> Vec<ColumnId> {
        self.order.into_iter().filter(|id| !id.required() && available(*id, location)).collect()
    }

    /// Move `id` before (or `after`) `target` (`MoveColumn`).
    pub fn move_column(&mut self, id: ColumnId, target: ColumnId, after: bool) {
        if id == target {
            return;
        }
        let mut ids: Vec<ColumnId> = self.order.into_iter().filter(|x| *x != id).collect();
        let Some(at) = ids.iter().position(|x| *x == target) else { return };
        ids.insert(if after { at + 1 } else { at }, id);
        self.order.copy_from_slice(&ids);
    }

    /// Follow a header dragged to another place: the shown columns were `before` and are `after` now. Files moves
    /// one column next to the one it was dropped by (`HeaderGrid_ReorderPointerReleased`).
    pub fn follow_reorder(&mut self, before: &[ColumnId], after: &[ColumnId]) {
        let Some(first) = before.iter().zip(after).position(|(b, a)| b != a) else { return };
        let Some(last) = before.iter().zip(after).rposition(|(b, a)| b != a) else { return };
        if after[first] == before[last] {
            // the last moved back to `first`, before the column that was there
            self.move_column(before[last], before[first], false);
        } else {
            // the first moved on to `last`, after the column that is before it now
            self.move_column(before[first], after[last - 1], true);
        }
    }

    /// The text kept in the layouts database: `columns=name:240,...` in order, and the hidden ones.
    #[must_use]
    pub fn render(&self) -> String {
        let columns: Vec<String> = self.order.iter().map(|id| format!("{}:{}", id.key(), self.width(*id))).collect();
        let hidden: Vec<&str> = self.order.iter().filter(|id| !self.shown(**id)).map(|id| id.key()).collect();
        format!("columns={}\nhidden={}\n", columns.join(","), hidden.join(","))
    }

    /// Read `columns` and `hidden` (as [`Self::render`] writes them) over `self`; a part not understood keeps its
    /// value.
    #[must_use]
    pub fn parse(self, columns: Option<&str>, hidden: Option<&str>) -> Self {
        let mut widths = self.widths;
        let mut order = Vec::new();
        for part in columns.unwrap_or_default().split(',') {
            let Some((key, width)) = part.split_once(':') else { continue };
            let (Some(id), Ok(width)) = (ColumnId::from_key(key), width.parse()) else { continue };
            order.push(id);
            widths[id.index()] = width;
        }
        if order.is_empty() {
            order = self.order.to_vec();
        }
        let shown = hidden.map_or(self.shown, |hidden| {
            let hidden: Vec<Option<ColumnId>> = hidden.split(',').map(ColumnId::from_key).collect();
            BUILT_IN.map(|id| !hidden.contains(&Some(id)))
        });
        Self::new(&order, widths, shown)
    }
}

/// `ResizeColumnToFit`: the width that fits column `id`, whose longest text is `longest` characters, from the widths
/// of a letter in its longest texts shown (`MeasureTextColumnEstimate`: each sample's width over its length); None
/// when there is nothing to measure (no items, or a column of no text).
#[must_use]
pub fn fit_width(id: ColumnId, longest: usize, per_letter: &[f64]) -> Option<i32> {
    if longest == 0 || per_letter.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // a handful of samples, a text's length
    let (count, longest) = (per_letter.len() as f64, longest as f64);
    let mean = per_letter.iter().sum::<f64>() / count;
    let most = per_letter.iter().copied().fold(0.0, f64::max);
    // weighted between the mean and the most, as the width is an estimate
    let mut fit = f64::midpoint(mean, most) * longest;
    if fit <= 1.0 {
        return None;
    }
    if id == ColumnId::Name {
        fit += FIT_NAME_EXTRA;
    }
    let least = fit.max(f64::from(MIN_WIDTH));
    let width = (least + FIT_HEADER_EXTRA).min(f64::from(id.max_width()));
    #[allow(clippy::cast_possible_truncation)] // within the column's limits
    Some(width.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(layout: &ColumnLayout, location: Location) -> Vec<&'static str> {
        layout.visible(location).into_iter().map(ColumnId::key).collect()
    }

    #[test]
    fn each_place_has_files_columns_in_files_order() {
        let layout = ColumnLayout::default();
        assert_eq!(ids(&layout, Location::Folder), ["name", "date_modified", "type", "size"]);
        assert_eq!(
            ids(&layout, Location::RecycleBin),
            ["name", "original_path", "date_deleted", "date_modified", "type", "size"]
        );
        assert_eq!(ids(&layout, Location::Search), ["name", "path", "date_modified", "type", "size"]);
        // the menu: every column the place has but Name, shown or not
        let mut hidden = layout;
        hidden.set_shown(ColumnId::Type, false);
        hidden.set_shown(ColumnId::Name, false);
        assert_eq!(ids(&hidden, Location::Folder), ["name", "date_modified", "size"], "Name cannot be hidden");
        let menu: Vec<_> = hidden.menu(Location::Folder).into_iter().map(ColumnId::key).collect();
        assert_eq!(menu, ["date_modified", "type", "size"]);
    }

    #[test]
    fn widths_keep_to_files_limits() {
        let mut layout = ColumnLayout::default();
        assert_eq!(BUILT_IN.map(|id| layout.width(id)), [240, 200, 200, 200, 200, 140, 100]);
        layout.set_width(ColumnId::Size, 10);
        assert_eq!(layout.width(ColumnId::Size), 50);
        layout.set_width(ColumnId::Size, 5000);
        assert_eq!(layout.width(ColumnId::Size), 800);
        layout.set_width(ColumnId::Name, 5000);
        assert_eq!(layout.width(ColumnId::Name), 1000);
        layout.set_width(ColumnId::Path, 700);
        assert_eq!(layout.width(ColumnId::Path), 500);
    }

    #[test]
    fn columns_move_as_files_moves_them() {
        let mut layout = ColumnLayout::default();
        layout.move_column(ColumnId::Size, ColumnId::DateModified, false);
        assert_eq!(ids(&layout, Location::Folder), ["name", "size", "date_modified", "type"]);
        // a header dragged: Size (last) dropped before Name
        let mut dragged = ColumnLayout::default();
        dragged.follow_reorder(
            &[ColumnId::Name, ColumnId::DateModified, ColumnId::Type, ColumnId::Size],
            &[ColumnId::Size, ColumnId::Name, ColumnId::DateModified, ColumnId::Type],
        );
        assert_eq!(dragged.order()[0], ColumnId::Size);
        assert_eq!(ids(&dragged, Location::Folder), ["size", "name", "date_modified", "type"]);
        // Name dragged on past Type
        let mut on = ColumnLayout::default();
        on.follow_reorder(
            &[ColumnId::Name, ColumnId::DateModified, ColumnId::Type, ColumnId::Size],
            &[ColumnId::DateModified, ColumnId::Type, ColumnId::Name, ColumnId::Size],
        );
        assert_eq!(ids(&on, Location::Folder), ["date_modified", "type", "name", "size"]);
        // nothing moved
        let before = on;
        on.follow_reorder(&[ColumnId::Name], &[ColumnId::Name]);
        assert_eq!(on, before);
    }

    #[test]
    fn a_saved_order_is_mended_as_files_mends_it() {
        // a column not named goes back to its default place; repeated ones are left out
        let layout = ColumnLayout::new(
            &[ColumnId::Size, ColumnId::Size, ColumnId::Name],
            BUILT_IN.map(ColumnId::default_width),
            [true; COUNT],
        );
        let order: Vec<_> = layout.order().into_iter().map(ColumnId::key).collect();
        assert_eq!(order, ["size", "path", "original_path", "date_deleted", "date_modified", "type", "name"]);
    }

    #[test]
    fn a_layout_is_kept_and_read_back() {
        let mut layout = ColumnLayout::default();
        layout.set_width(ColumnId::Type, 333);
        layout.set_shown(ColumnId::Size, false);
        layout.move_column(ColumnId::Type, ColumnId::Name, false);
        let text = layout.render();
        let line = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)).map(str::to_owned);
        let read = ColumnLayout::default().parse(line("columns=").as_deref(), line("hidden=").as_deref());
        assert_eq!(read, layout);
        // garbled parts keep the defaults; a width out of bounds is brought within them
        let garbled = ColumnLayout::default().parse(Some("nope:3,size:x,type:9000"), Some("name,bogus"));
        assert_eq!(garbled.width(ColumnId::Type), 800);
        assert_eq!(garbled.width(ColumnId::Size), 100);
        assert!(garbled.shown(ColumnId::Name), "Name is always shown");
        assert_eq!(garbled.order(), BUILT_IN, "the columns not named go back to their places");
    }

    #[test]
    fn fitting_follows_resize_column_to_fit() {
        // 7 px a letter at most, 6 on average of the samples: (6.5 * 20) = 130, + 36
        assert_eq!(fit_width(ColumnId::Type, 20, &[5.0, 6.0, 7.0]), Some(166));
        // Name gets 20 more
        assert_eq!(fit_width(ColumnId::Name, 20, &[5.0, 6.0, 7.0]), Some(186));
        // never below 50 + 36, never above the column's most
        assert_eq!(fit_width(ColumnId::Size, 2, &[5.0]), Some(86));
        assert_eq!(fit_width(ColumnId::Path, 400, &[7.0]), Some(500));
        assert_eq!(fit_width(ColumnId::Name, 400, &[7.0]), Some(1000));
        // nothing to measure
        assert_eq!(fit_width(ColumnId::Size, 0, &[5.0]), None);
        assert_eq!(fit_width(ColumnId::Size, 4, &[]), None);
    }
}
