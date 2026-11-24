// SPDX-License-Identifier: MPL-2.0
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was
// not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/SortOption.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/GroupOption.cs (MPL-2.0)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/SortDirection.cs (MPL-2.0)

//! What a folder's items are sorted and grouped by, with Files' numbering: the numbers are what Files stores in
//! its layout preferences and settings export, so File Explorer reads and writes the same values.

/// What items are sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SortOption {
    /// Sort by name.
    Name = 0,
    /// Sort by date modified.
    DateModified = 1,
    /// Sort by date created.
    DateCreated = 2,
    /// Sort by size.
    Size = 3,
    /// Sort by file type.
    FileType = 4,
    /// Sort by sync status (cloud drives).
    SyncStatus = 5,
    /// Sort by file tags.
    FileTag = 6,
    /// Sort by original folder (the Recycle Bin).
    OriginalFolder = 7,
    /// Sort by date deleted (the Recycle Bin).
    DateDeleted = 8,
    /// Sort by path (search results).
    Path = 9,
    /// Sort by the property stored in the folder preferences.
    Property = 10,
}

/// What items are grouped by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum GroupOption {
    /// No grouping.
    None = 0,
    /// Group by name.
    Name = 1,
    /// Group by date modified.
    DateModified = 2,
    /// Group by date created.
    DateCreated = 3,
    /// Group by size.
    Size = 4,
    /// Group by file type.
    FileType = 5,
    /// Group by sync status (cloud drives).
    SyncStatus = 6,
    /// Group by file tags.
    FileTag = 7,
    /// Group by original folder (the Recycle Bin).
    OriginalFolder = 8,
    /// Group by date deleted (the Recycle Bin).
    DateDeleted = 9,
    /// Group by folder path (libraries).
    FolderPath = 10,
    /// Group by the property stored in the folder preferences.
    Property = 11,
}

/// Which way items are sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SortDirection {
    /// Ascending.
    Ascending = 0,
    /// Descending.
    Descending = 1,
}

macro_rules! numbered {
    ($kind:ident { $($name:ident),* $(,)? }) => {
        impl $kind {
            /// The option Files stores as `number`, if there is one.
            #[must_use]
            pub fn from_number(number: u8) -> Option<Self> {
                [$(Self::$name),*].into_iter().find(|option| *option as u8 == number)
            }
        }
    };
}

numbered!(SortOption {
    Name,
    DateModified,
    DateCreated,
    Size,
    FileType,
    SyncStatus,
    FileTag,
    OriginalFolder,
    DateDeleted,
    Path,
    Property
});
numbered!(GroupOption {
    None,
    Name,
    DateModified,
    DateCreated,
    Size,
    FileType,
    SyncStatus,
    FileTag,
    OriginalFolder,
    DateDeleted,
    FolderPath,
    Property
});
numbered!(SortDirection { Ascending, Descending });

#[cfg(test)]
mod tests {
    use super::{GroupOption, SortDirection, SortOption};

    #[test]
    fn options_keep_files_numbers() {
        assert_eq!(SortOption::from_number(0), Some(SortOption::Name));
        assert_eq!(SortOption::from_number(9), Some(SortOption::Path));
        assert_eq!(SortOption::from_number(10), Some(SortOption::Property));
        assert_eq!(SortOption::from_number(11), None);
        assert_eq!(GroupOption::from_number(0), Some(GroupOption::None));
        assert_eq!(GroupOption::from_number(10), Some(GroupOption::FolderPath));
        assert_eq!(GroupOption::from_number(12), None);
        assert_eq!(SortDirection::from_number(1), Some(SortDirection::Descending));
        assert_eq!(SortDirection::from_number(2), None);
    }
}
