// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Operations/FilesystemHelpers.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Operations/FilesystemOperations.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Strings/en-US/Resources.resw (MIT)

//! Names as Files checks and makes them: whether a name may be given to a new or renamed item (Windows' reserved
//! characters and device names), a name cleaned of reserved characters, the name of a new shortcut ("X - shortcut")
//! and the free name a copy takes when its own is taken ("a (1).txt", "a (2).txt" …).
//!
//! The file-name parts are .NET's `Path` functions as they behave on Linux, where `/` is the only separator.

/// Windows' reserved characters; with alternate data streams shown, `:` is allowed (it names a stream).
const RESTRICTED: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
const STREAM_SEPARATOR: char = ':';
/// Windows' reserved device names (a name that is one, or one followed by a dot, is refused).
const RESTRICTED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];
/// Files' `ShortcutCreateNewSuffix` string ("{0} - shortcut") and Windows' shortcut extension.
const SHORTCUT_SUFFIX: &str = " - shortcut";
const SHORTCUT_EXTENSION: &str = ".lnk";
const TEMPLATE_QUOTE: char = '"';
const TEMPLATE_START: [char; 3] = ['"', '%', 's'];
/// How many names Files tries for a copy (`++attempt < 1024`, from 1).
const ATTEMPTS: u16 = 1024;
const SEPARATOR: char = '/';
const DOT: char = '.';

fn restricted(streams_shown: bool) -> impl Fn(char) -> bool {
    move |c| RESTRICTED.contains(&c) && !(streams_shown && c == STREAM_SEPARATOR)
}

/// `ContainsRestrictedCharacters`.
#[must_use]
pub fn contains_restricted_characters(name: &str, streams_shown: bool) -> bool {
    name.chars().any(restricted(streams_shown))
}

/// `ContainsRestrictedFileName`: the name is a device name, or starts with one followed by a dot (any case).
#[must_use]
pub fn contains_restricted_file_name(name: &str) -> bool {
    RESTRICTED_NAMES.iter().any(|device| {
        name.get(..device.len()).is_some_and(|start| start.eq_ignore_ascii_case(device))
            && (name.len() == device.len() || name[device.len()..].starts_with(DOT))
    })
}

/// `IsValidForFilename`: not empty or blank, no reserved character, not a device name.
#[must_use]
pub fn is_valid_for_filename(name: &str, streams_shown: bool) -> bool {
    !name.chars().all(char::is_whitespace)
        && !contains_restricted_characters(name, streams_shown)
        && !contains_restricted_file_name(name)
}

/// `FilterRestrictedCharacters`: the name without its reserved characters.
#[must_use]
pub fn filter_restricted_characters(name: &str, streams_shown: bool) -> String {
    let refused = restricted(streams_shown);
    name.chars().filter(|&c| !refused(c)).collect()
}

/// `GetShortcutNamingPreference`: the name of a new shortcut to `item_name`, from Explorer's naming template
/// (the `ShortcutNameTemplate` registry value, `"%s - Shortcut.lnk"` style) or, without one, Files' own suffix.
#[must_use]
pub fn shortcut_name(item_name: Option<&str>, template: Option<&str>) -> String {
    let item_name = item_name.unwrap_or_default();
    match template {
        None => format!("{item_name}{SHORTCUT_SUFFIX}{SHORTCUT_EXTENSION}"),
        Some(template) => {
            // Trim the quotes and the "%s" from the string.
            let trimmed = template.trim_start_matches(TEMPLATE_START).trim_end_matches(TEMPLATE_QUOTE);
            format!("{item_name}{trimmed}")
        }
    }
}

/// .NET's `Path.GetFileName`: what follows the last separator.
#[must_use]
pub fn file_name(path: &str) -> &str {
    path.rfind(SEPARATOR).map_or(path, |i| &path[i + 1..])
}

/// .NET's `Path.GetExtension`: from the file name's last dot, unless the dot ends it (then empty).
#[must_use]
pub fn extension(path: &str) -> &str {
    let name = file_name(path);
    match name.rfind(DOT) {
        Some(i) if i + 1 < name.len() => &name[i..],
        _ => "",
    }
}

/// .NET's `Path.GetFileNameWithoutExtension`: the file name up to its last dot.
#[must_use]
pub fn file_name_without_extension(path: &str) -> &str {
    let name = file_name(path);
    name.rfind(DOT).map_or(name, |i| &name[..i])
}

/// The name a copy of `name` gets (`CopyAsync`'s unique-name loop): its own, then "stem (1).ext", "stem (2).ext" …
/// until `create` makes one (it returns false for a name that is taken); `None` when 1 023 names were all taken.
/// Returns the name made and how many were tried.
pub fn unique_copy_name(name: &str, mut create: impl FnMut(&str) -> bool) -> (Option<String>, u16) {
    let mut desired = file_name(name).to_owned();
    let stem = file_name_without_extension(&desired).to_owned();
    let extension = extension(&desired).to_owned();
    let mut attempt: u16 = 1;
    loop {
        if create(&desired) {
            return (Some(desired), attempt);
        }
        desired = format!("{stem} ({attempt}){extension}");
        attempt += 1;
        if attempt >= ATTEMPTS {
            return (None, attempt - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        extension, file_name_without_extension, filter_restricted_characters, is_valid_for_filename, shortcut_name,
        unique_copy_name,
    };

    #[test]
    fn windows_reserved_names_and_characters_are_refused() {
        assert!(is_valid_for_filename("CONsole", false));
        assert!(!is_valid_for_filename("con.txt", false));
        assert!(!is_valid_for_filename("Lpt9", false));
        assert!(!is_valid_for_filename("   ", false));
        assert!(!is_valid_for_filename("a:b", false));
        assert!(is_valid_for_filename("a:b", true));
        assert_eq!(filter_restricted_characters("a<b>:c", true), "ab:c");
    }

    #[test]
    fn shortcut_names_follow_the_template() {
        assert_eq!(shortcut_name(Some("Report"), None), "Report - shortcut.lnk");
        assert_eq!(shortcut_name(Some("x"), Some("\"%s - Shortcut.lnk\"")), "x - Shortcut.lnk");
    }

    #[test]
    fn names_split_as_dotnet_splits_them() {
        assert_eq!(extension(".bashrc"), ".bashrc");
        assert_eq!(file_name_without_extension(".bashrc"), "");
        assert_eq!(extension("trailing."), "");
        assert_eq!(file_name_without_extension("archive.tar.gz"), "archive.tar");
        assert_eq!(extension("backup.tar.zst"), ".zst");
        assert_eq!(extension("release.v1.2/notes"), "");
        assert_eq!(file_name_without_extension("release.v1.2/logs.tar.xz"), "logs.tar");
        assert_eq!(extension("Résumé 履歴書.pdf"), ".pdf");
        assert_eq!(file_name_without_extension("Résumé 履歴書.pdf"), "Résumé 履歴書");
    }

    #[test]
    fn a_copy_takes_the_first_free_name() {
        let mut taken: HashSet<String> = ["a.txt", "a (1).txt"].map(String::from).into();
        assert_eq!(unique_copy_name("a.txt", |n| taken.insert(n.to_owned())), (Some("a (2).txt".to_owned()), 3));
        assert_eq!(unique_copy_name("b", |_| false), (None, 1023));
    }

    #[test]
    fn a_copy_keeps_only_the_last_extension() {
        let mut taken: HashSet<String> = ["backup.tar.zst", "Ünïcödé 文件.tar.xz"].map(String::from).into();
        let mut create = |n: &str| taken.insert(n.to_owned());
        assert_eq!(unique_copy_name("backup.tar.zst", &mut create).0.as_deref(), Some("backup.tar (1).zst"));
        assert_eq!(unique_copy_name("Ünïcödé 文件.tar.xz", &mut create).0.as_deref(), Some("Ünïcödé 文件.tar (1).xz"));
        assert_eq!(unique_copy_name("release.v1.2/notes", &mut create).0.as_deref(), Some("notes"));
    }

    #[test]
    fn archive_unicode_long_path_and_reserved_name_edge_cases() {
        // Multi-extension archive suffixes & dotted folder paths.
        assert_eq!(extension("pkg-0.2.3-x86_64.pkg.tar.zst"), ".zst");
        assert_eq!(file_name_without_extension("pkg-0.2.3-x86_64.pkg.tar.zst"), "pkg-0.2.3-x86_64.pkg.tar");
        assert_eq!(extension("/srv/releases.v2.0.final/source.tar.bz2"), ".bz2");
        assert_eq!(file_name_without_extension("/srv/releases.v2.0.final/source.tar.bz2"), "source.tar");
        assert_eq!(extension("/home/user/project.2026.12/README"), "");
        assert_eq!(file_name_without_extension("/home/user/project.2026.12/README"), "README");

        // Reserved device names with multi-extension archives remain refused; safe prefixes pass.
        assert!(!is_valid_for_filename("CON.tar.zst", false));
        assert!(!is_valid_for_filename("nul.tar.xz", false));
        assert!(!is_valid_for_filename("COM1.log.gz", false));
        assert!(is_valid_for_filename("console.tar.zst", false));
        assert!(is_valid_for_filename("📦 backup 2026 — 日本語.tar.zst", false));

        // Long UTF-8 path + repeated collisions keep exact stem/extension integrity.
        let long_stem = "a".repeat(220);
        let long_archive = format!("/deep/nested.v1/sub.v2/{long_stem}.tar.zst");
        let mut taken: HashSet<String> =
            [format!("{long_stem}.tar.zst"), format!("{long_stem}.tar (1).zst")].into_iter().collect();
        let (made, attempts) = unique_copy_name(&long_archive, |n| taken.insert(n.to_owned()));
        assert_eq!(made.as_deref(), Some(format!("{long_stem}.tar (2).zst").as_str()));
        assert_eq!(attempts, 3);
    }
}
