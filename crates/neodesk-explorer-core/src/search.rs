// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Search/FolderSearch.cs (MIT)

//! Searching a folder and its subfolders (SRCH-01, AC-FILES-1-5).
//!
//! Files asks Windows Search first, where the folder is indexed, then walks the folder itself for what the index
//! does not hold (`SearchWithWin32`), matching names against `*<query>*` with Win32 wildcards, case-insensitively.
//! File Explorer does the same with NeoDesk's file index (`neodesk-indexer`, the launcher's index) in Windows
//! Search's place: indexed folders answer from the index at once; the walk then adds whatever the index leaves out
//! (hidden items, dependency and build folders) and covers folders outside the index entirely.
//!
//! The pattern is Files' `QueryWithWildcard`: "report" is `*report*`, and a query with a dot matches the part after
//! the last dot as the extension's start (".docx" is `**.docx*`, "a.b.c" is `*a.b*.c*`). Files' AQS and tag queries
//! (`kind:`, `tag:`) are Phase 3.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gio::prelude::*;

use crate::item::Item;
use crate::listing;

/// Index results handed over per batch: the first batch is on screen at once.
pub const BATCH: usize = 200;
/// At most this many index rows are read per search (a search box, not an export).
pub const INDEX_LIMIT: usize = 100_000;
const WALK_ATTRIBUTES: &str = "standard::name,standard::type,standard::is-hidden,standard::is-symlink";

/// Where a result came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// NeoDesk's file index.
    Index,
    /// File Explorer's own walk.
    Walk,
}

/// Files' `QueryWithWildcard` with the walk's leading `*`: the Win32 pattern names are matched against.
#[must_use]
pub fn pattern(query: &str) -> String {
    let with_wildcard = match query.rfind('.') {
        Some(at) if !query.is_empty() => format!("{}*.{}*", &query[..at], &query[at + 1..]),
        _ => format!("{query}*"),
    };
    format!("*{with_wildcard}")
}

fn fold(c: char) -> char {
    // Win32 matching ignores case by upper-casing each character (invariant culture, one to one).
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// Whether `name` matches the Win32 `pattern` (`*` any run, `?` one character), ignoring case.
#[must_use]
pub fn matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().map(fold).collect();
    let name: Vec<char> = name.chars().map(fold).collect();
    let (mut p, mut n) = (0, 0);
    let (mut star, mut resume) = (None, 0);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            resume = n;
            p += 1;
        } else if let Some(at) = star {
            p = at + 1;
            resume += 1;
            n = resume;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// The pattern as an SQL `LIKE` over the index's lowercased names (a superset: results are matched again).
#[must_use]
pub fn like(pattern: &str) -> String {
    let mut out = String::new();
    for c in pattern.to_lowercase().chars() {
        match c {
            '*' => out.push('%'),
            '?' => out.push('_'),
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out
}

/// What a search looks at.
#[derive(Debug, Clone)]
pub struct Search {
    /// The folder searched, with everything below it.
    pub root: PathBuf,
    /// What was typed.
    pub query: String,
    /// The file index to ask first, when the root is inside the indexed folders.
    pub index: Option<PathBuf>,
    /// "Show hidden items".
    pub show_hidden: bool,
    /// "Show dot files".
    pub show_dot_files: bool,
}

impl Search {
    /// Run the search, handing results to `found` in batches as they come; returns how many were found. The index
    /// answers first (when there is one and it is ready), then the walk adds what it does not hold.
    pub fn run(&self, cancellable: &gio::Cancellable, mut found: impl FnMut(Vec<Item>, Source)) -> usize {
        let pattern = pattern(&self.query);
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut total = 0;
        if let Some(db) = &self.index
            && let Ok(rows) =
                neodesk_indexer::store::entries_under(db, &self.root.to_string_lossy(), &like(&pattern), INDEX_LIMIT)
        {
            let mut batch = Vec::with_capacity(BATCH);
            for row in rows {
                if cancellable.is_cancelled() {
                    return total;
                }
                if !matches(&pattern, &row.name) {
                    continue;
                }
                let path = PathBuf::from(&row.path);
                let Ok(item) = listing::item_at(&gio::File::for_path(&path)) else { continue }; // gone since
                seen.insert(path);
                if item.visible(self.show_hidden, self.show_dot_files) {
                    batch.push(item);
                }
                if batch.len() == BATCH {
                    total += batch.len();
                    found(std::mem::take(&mut batch), Source::Index);
                }
            }
            if !batch.is_empty() {
                total += batch.len();
                found(batch, Source::Index);
            }
        }
        total + self.walk(&pattern, &seen, cancellable, &mut found)
    }

    fn walk(
        &self,
        pattern: &str,
        seen: &HashSet<PathBuf>,
        cancellable: &gio::Cancellable,
        found: &mut impl FnMut(Vec<Item>, Source),
    ) -> usize {
        let mut pending = std::collections::VecDeque::from([gio::File::for_path(&self.root)]);
        let mut total = 0;
        while let Some(folder) = pending.pop_front() {
            if cancellable.is_cancelled() {
                break;
            }
            let Ok(children) = folder.enumerate_children(
                WALK_ATTRIBUTES,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(cancellable),
            ) else {
                continue; // unreadable: skipped, as Files skips a folder FindFirstFile cannot open
            };
            let mut batch = Vec::new();
            while let Ok(Some(info)) = children.next_file(Some(cancellable)) {
                let child = folder.child(info.name());
                let name = info.name();
                // A hidden folder's contents count as hidden: Files walks into hidden folders, but on Linux a dot
                // folder (`~/.cache`) holds thousands of files nobody sees, so it is walked only when it is shown.
                let dot = name.to_string_lossy().starts_with('.');
                let shown = (self.show_dot_files || !dot) && (self.show_hidden || dot || !info.is_hidden());
                if info.file_type() == gio::FileType::Directory && !info.is_symlink() && shown {
                    pending.push_back(child.clone());
                }
                if !matches(pattern, &name.to_string_lossy()) {
                    continue;
                }
                let Some(path) = child.path() else { continue };
                if seen.contains(&path) {
                    continue;
                }
                if let Ok(item) = listing::item_at(&child)
                    && item.visible(self.show_hidden, self.show_dot_files)
                {
                    batch.push(item);
                }
            }
            if !batch.is_empty() {
                total += batch.len();
                found(batch, Source::Walk);
            }
        }
        total
    }
}

/// Whether `path` is inside `roots` and outside `excluded` (the indexer's rules), so the index holds its tree.
#[must_use]
pub fn indexed(path: &Path, rules: &neodesk_indexer::walker::Rules) -> bool {
    let text = path.to_string_lossy();
    rules.root_of(&text).is_some() && !rules.is_excluded(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pattern_is_files_query_with_wildcard() {
        assert_eq!(pattern("report"), "*report*");
        assert_eq!(pattern(".docx"), "**.docx*");
        assert_eq!(pattern("a.b.c"), "*a.b*.c*");
        assert_eq!(pattern(""), "**");
    }

    #[test]
    fn names_match_win32_wildcards_ignoring_case() {
        assert!(matches("*report*", "Annual REPORT 2026.pdf"));
        assert!(matches("**.docx*", "letter.DOCX"));
        assert!(!matches("**.docx*", "docx notes.txt"));
        assert!(matches("*r?port*", "raport"));
        assert!(matches("*a.b*.c*", "a.b.final.c"));
        assert!(!matches("*report*", "repo"));
        assert!(matches("**", ""));
        assert!(matches("*é*", "CAFÉ"));
    }

    #[test]
    fn like_is_a_superset_with_sql_escapes() {
        assert_eq!(like("*Report_100%*"), "%report\\_100\\%%");
        assert_eq!(like("*r?p*"), "%r_p%");
    }

    #[test]
    fn the_walk_finds_names_below_and_honours_hidden_items() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::create_dir_all(dir.path().join(".cache")).unwrap();
        std::fs::create_dir_all(dir.path().join("secret")).unwrap();
        std::fs::write(dir.path().join(".hidden"), "secret\n").unwrap();
        std::fs::write(dir.path().join("secret/report.bak"), b"").unwrap();
        std::fs::write(dir.path().join("a/b/Report.txt"), b"").unwrap();
        std::fs::write(dir.path().join("report.md"), b"").unwrap();
        std::fs::write(dir.path().join(".cache/report.tmp"), b"").unwrap();
        std::fs::write(dir.path().join("other.txt"), b"").unwrap();
        let search_with = |dot, hidden| Search {
            root: dir.path().to_path_buf(),
            query: "report".to_owned(),
            index: None,
            show_hidden: hidden,
            show_dot_files: dot,
        };
        let search = |dot| search_with(dot, false);
        let mut names = Vec::new();
        let count = search(false).run(&gio::Cancellable::new(), |items, source| {
            assert_eq!(source, Source::Walk);
            names.extend(items.into_iter().map(|i| i.name));
        });
        names.sort();
        assert_eq!((count, names), (2, vec!["Report.txt".to_owned(), "report.md".to_owned()]));
        let mut with_dots = 0;
        search(true).run(&gio::Cancellable::new(), |items, _| with_dots += items.len());
        assert_eq!(with_dots, 3, "dot folders are walked when dot files are shown");
        let mut with_hidden = 0;
        search_with(false, true).run(&gio::Cancellable::new(), |items, _| with_hidden += items.len());
        assert_eq!(with_hidden, 3, "a folder with the Hidden attribute is walked when hidden items are shown");
        let cancelled = gio::Cancellable::new();
        cancelled.cancel();
        assert_eq!(search(false).run(&cancelled, |_, _| {}), 0);
    }
}
