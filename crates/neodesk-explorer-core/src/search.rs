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
use neodesk_core::media::{self, MediaKind};

use crate::item::Item;
use crate::listing;

/// Index results handed over per batch: the first batch is on screen at once.
pub const BATCH: usize = 200;
/// At most this many index rows are read per search (a search box, not an export).
pub const INDEX_LIMIT: usize = 100_000;
const WALK_ATTRIBUTES: &str = "standard::name,standard::type,standard::is-hidden,standard::is-symlink,standard::size";

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

/// Pictures that are not photos, beside [`media::PICTURES`].
const DRAWING_EXTS: &[&str] = &["svg", "ico"];
const ARCHIVE_EXTS: &[&str] = &["zip", "tar", "gz", "tgz", "zst", "tzst", "xz", "txz", "bz2", "tbz2", "7z", "rar"];
const DOCUMENT_EXTS: &[&str] =
    &["pdf", "txt", "md", "markdown", "doc", "docx", "odt", "rtf", "csv", "xls", "xlsx", "ods", "ppt", "pptx", "odp"];

/// High-level file category filter for AQS `kind:<value>` queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// Directories only.
    Folder,
    /// Non-directory files.
    File,
    /// Image files.
    Image,
    /// Video files.
    Video,
    /// Audio files.
    Audio,
    /// Archive files.
    Archive,
    /// Document files.
    Document,
}

impl FileKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "folder" | "folders" | "dir" | "directory" => Some(Self::Folder),
            "file" | "files" => Some(Self::File),
            "image" | "images" | "img" | "photo" | "photos" | "picture" | "pictures" => Some(Self::Image),
            "video" | "videos" | "movie" | "movies" => Some(Self::Video),
            "audio" | "music" | "sound" => Some(Self::Audio),
            "archive" | "archives" | "compressed" => Some(Self::Archive),
            "document" | "documents" | "doc" | "docs" => Some(Self::Document),
            _ => None,
        }
    }

    fn matches(self, name: &str, is_dir: bool) -> bool {
        match self {
            Self::Folder => is_dir,
            Self::File => !is_dir,
            Self::Image => {
                let is_picture = media::kind_of(Path::new(name)) == Some(MediaKind::Picture);
                !is_dir && (is_picture || has_extension_in(name, DRAWING_EXTS))
            }
            Self::Video => !is_dir && media::kind_of(Path::new(name)) == Some(MediaKind::Video),
            Self::Audio => !is_dir && media::kind_of(Path::new(name)) == Some(MediaKind::Audio),
            Self::Archive => !is_dir && has_extension_in(name, ARCHIVE_EXTS),
            Self::Document => !is_dir && has_extension_in(name, DOCUMENT_EXTS),
        }
    }
}

/// File size comparison predicate for AQS `size:<op><amount><unit>` queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeFilter {
    /// Strictly larger than `n` bytes (`size:>10MB`).
    Greater(u64),
    /// At least `n` bytes (`size:>=10MB`).
    GreaterEq(u64),
    /// Strictly smaller than `n` bytes (`size:<500KB`).
    Less(u64),
    /// At most `n` bytes (`size:<=500KB`).
    LessEq(u64),
    /// Exactly `n` bytes (`size:=1024B` or `size:0`).
    Equal(u64),
}

impl SizeFilter {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let (ctor, rest): (fn(u64) -> Self, &str) = if let Some(r) = trimmed.strip_prefix(">=") {
            (Self::GreaterEq, r)
        } else if let Some(r) = trimmed.strip_prefix("<=") {
            (Self::LessEq, r)
        } else if let Some(r) = trimmed.strip_prefix('>') {
            (Self::Greater, r)
        } else if let Some(r) = trimmed.strip_prefix('<') {
            (Self::Less, r)
        } else if let Some(r) = trimmed.strip_prefix('=') {
            (Self::Equal, r)
        } else {
            (Self::Equal, trimmed)
        };
        parse_byte_size(rest).map(ctor)
    }

    const fn matches(self, bytes: u64) -> bool {
        match self {
            Self::Greater(limit) => bytes > limit,
            Self::GreaterEq(limit) => bytes >= limit,
            Self::Less(limit) => bytes < limit,
            Self::LessEq(limit) => bytes <= limit,
            Self::Equal(limit) => bytes == limit,
        }
    }
}

fn parse_byte_size(raw: &str) -> Option<u64> {
    let text = raw.trim().to_ascii_uppercase();
    if text.is_empty() {
        return None;
    }
    let (num_str, mult) = if let Some(n) = text.strip_suffix("GB").or_else(|| text.strip_suffix('G')) {
        (n, GIB)
    } else if let Some(n) = text.strip_suffix("MB").or_else(|| text.strip_suffix('M')) {
        (n, MIB)
    } else if let Some(n) = text.strip_suffix("KB").or_else(|| text.strip_suffix('K')) {
        (n, KIB)
    } else if let Some(n) = text.strip_suffix('B') {
        (n, 1)
    } else {
        (text.as_str(), 1)
    };
    let value: u64 = num_str.trim().parse().ok()?;
    value.checked_mul(mult)
}

fn lower_extension(name: &str) -> Option<String> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

fn has_extension_in(name: &str, allowed: &[&str]) -> bool {
    lower_extension(name).is_some_and(|ext| allowed.contains(&ext.as_str()))
}

/// Structured AQS query parsed from a search box string (`ext:pdf`, `kind:image`, `size:>10MB`, plus name terms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    /// Win32 wildcard pattern for the free-text portion, when any name terms were given.
    pub name_pattern: Option<String>,
    /// Required lowercase file extensions without leading dot (`ext:pdf`).
    pub extensions: Vec<String>,
    /// Required file kind (`kind:folder`, `kind:image`, ...).
    pub kind: Option<FileKind>,
    /// Required file size predicates (`size:>10MB`, `size:<500KB`, ...).
    pub sizes: Vec<SizeFilter>,
}

impl ParsedQuery {
    /// Parse a user search string into AQS filters plus optional Win32 name pattern.
    ///
    /// Plain queries without AQS prefixes preserve the exact single-pattern [`pattern`] behaviour.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let mut extensions = Vec::new();
        let mut kind = None;
        let mut sizes = Vec::new();
        let mut free_tokens = Vec::new();
        let mut had_structured = false;

        for token in raw.split_whitespace() {
            if let Some((prefix, value)) = token.split_once(':') {
                let lower_prefix = prefix.to_ascii_lowercase();
                match lower_prefix.as_str() {
                    "ext" | "extension" => {
                        let clean = value.trim_start_matches('.').to_ascii_lowercase();
                        if !clean.is_empty() {
                            extensions.push(clean);
                            had_structured = true;
                            continue;
                        }
                    }
                    "kind" | "type" => {
                        if let Some(parsed_kind) = FileKind::parse(value) {
                            kind = Some(parsed_kind);
                            had_structured = true;
                            continue;
                        }
                    }
                    "size" => {
                        if let Some(filter) = SizeFilter::parse(value) {
                            sizes.push(filter);
                            had_structured = true;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            free_tokens.push(token);
        }

        let name_pattern = if !had_structured {
            Some(pattern(raw))
        } else if free_tokens.is_empty() {
            None
        } else {
            Some(pattern(&free_tokens.join(" ")))
        };

        Self { name_pattern, extensions, kind, sizes }
    }

    /// Pattern passed to the SQLite file index for coarse candidate narrowing.
    #[must_use]
    pub fn index_pattern(&self) -> String {
        if let Some(pat) = &self.name_pattern {
            pat.clone()
        } else if self.extensions.len() == 1 {
            format!("*.{}", self.extensions[0])
        } else {
            "*".to_owned()
        }
    }

    /// Whether a filesystem entry with `name`, `is_dir`, and `size_bytes` satisfies every filter in this query.
    #[must_use]
    pub fn matches_item(&self, name: &str, is_dir: bool, size_bytes: u64) -> bool {
        if let Some(pat) = &self.name_pattern
            && !matches(pat, name)
        {
            return false;
        }
        if !self.extensions.is_empty() {
            if is_dir {
                return false;
            }
            let Some(ext) = lower_extension(name) else {
                return false;
            };
            if !self.extensions.contains(&ext) {
                return false;
            }
        }
        if let Some(kind) = self.kind
            && !kind.matches(name, is_dir)
        {
            return false;
        }
        if !self.sizes.is_empty() {
            if is_dir {
                return false;
            }
            if !self.sizes.iter().all(|f| f.matches(size_bytes)) {
                return false;
            }
        }
        true
    }
}

impl ParsedQuery {
    /// Whether `item`, which [`Self::matches_item`], holds what its name says: `kind:video` finds no TypeScript.
    fn matches_content(&self, item: &Item) -> bool {
        self.kind != Some(FileKind::Video)
            || gio::File::for_uri(&item.uri).path().is_none_or(|path| media::kind_of_file(&path).is_some())
    }
}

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
        let parsed = ParsedQuery::parse(&self.query);
        let index_pat = parsed.index_pattern();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut total = 0;
        if let Some(db) = &self.index
            && let Ok(rows) =
                neodesk_indexer::store::entries_under(db, &self.root.to_string_lossy(), &like(&index_pat), INDEX_LIMIT)
        {
            let mut batch = Vec::with_capacity(BATCH);
            for row in rows {
                if cancellable.is_cancelled() {
                    return total;
                }
                if let Some(pat) = &parsed.name_pattern
                    && !matches(pat, &row.name)
                {
                    continue;
                }
                let path = PathBuf::from(&row.path);
                let Ok(item) = listing::item_at(&gio::File::for_path(&path)) else { continue }; // gone since
                seen.insert(path);
                if item.visible(self.show_hidden, self.show_dot_files)
                    && parsed.matches_item(&item.name, item.is_dir, item.size)
                    && parsed.matches_content(&item)
                {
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
        total + self.walk(&parsed, &seen, cancellable, &mut found)
    }

    fn walk(
        &self,
        parsed: &ParsedQuery,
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
                let name_str = name.to_string_lossy();
                let is_dir = info.file_type() == gio::FileType::Directory;
                // A hidden folder's contents count as hidden: Files walks into hidden folders, but on Linux a dot
                // folder (`~/.cache`) holds thousands of files nobody sees, so it is walked only when it is shown.
                let dot = name_str.starts_with('.');
                let shown = (self.show_dot_files || !dot) && (self.show_hidden || dot || !info.is_hidden());
                if is_dir && !info.is_symlink() && shown {
                    pending.push_back(child.clone());
                }
                let size_bytes = info.attribute_uint64("standard::size");
                let is_desktop = !is_dir && name_str.to_ascii_lowercase().ends_with(".desktop");
                if !is_desktop && !parsed.matches_item(&name_str, is_dir, size_bytes) {
                    continue;
                }
                let Some(path) = child.path() else { continue };
                if seen.contains(&path) {
                    continue;
                }
                if let Ok(item) = listing::item_at(&child)
                    && item.visible(self.show_hidden, self.show_dot_files)
                    && parsed.matches_item(&item.name, item.is_dir, item.size)
                    && parsed.matches_content(&item)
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

    #[test]
    fn aqs_queries_filter_by_extension_kind_and_size() {
        let q = ParsedQuery::parse("report ext:pdf size:>10KB");
        assert_eq!(q.name_pattern.as_deref(), Some("*report*"));
        assert_eq!(q.extensions, vec!["pdf"]);
        assert_eq!(q.sizes, vec![SizeFilter::Greater(10 * KIB)]);
        assert!(q.matches_item("annual-report.pdf", false, 20 * KIB));
        assert!(!q.matches_item("annual-report.pdf", false, 4 * KIB));
        assert!(!q.matches_item("annual-report.txt", false, 20 * KIB));
        assert!(!q.matches_item("report.pdf", true, 20 * KIB));

        let img = ParsedQuery::parse("kind:image size:<=2MB");
        assert_eq!(img.index_pattern(), "*");
        assert!(img.matches_item("photo.WEBP", false, MIB));
        assert!(!img.matches_item("clip.mp4", false, MIB));
        assert!(!img.matches_item("huge.png", false, 3 * MIB));

        let video = ParsedQuery::parse("kind:video");
        assert!(video.matches_item("00001.mts", false, MIB) && video.matches_item("old.wmv", false, MIB));
        assert!(!video.matches_item("song.wma", false, MIB) && !video.matches_item("notes.txt", false, MIB));

        let dirs = ParsedQuery::parse("kind:folder");
        assert!(dirs.matches_item("Projects", true, 0));
        assert!(!dirs.matches_item("Projects.txt", false, 10));

        let ext_only = ParsedQuery::parse("ext:.rs");
        assert_eq!(ext_only.index_pattern(), "*.rs");
        assert!(ext_only.matches_item("main.rs", false, 500));
        assert!(!ext_only.matches_item("Cargo.toml", false, 500));
    }

    #[test]
    fn search_walk_executes_aqs_filters_against_real_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs/big.pdf"), vec![b'a'; 4096]).unwrap();
        std::fs::write(dir.path().join("docs/tiny.pdf"), b"hi").unwrap();
        std::fs::write(dir.path().join("docs/photo.png"), vec![b'p'; 4096]).unwrap();

        let search = Search {
            root: dir.path().to_path_buf(),
            query: "ext:pdf size:>=1KB".to_owned(),
            index: None,
            show_hidden: false,
            show_dot_files: false,
        };
        let mut names = Vec::new();
        let count = search.run(&gio::Cancellable::new(), |items, _| {
            names.extend(items.into_iter().map(|i| i.name));
        });
        assert_eq!((count, names), (1, vec!["big.pdf".to_owned()]));

        // Exercise indexed SQLite fast-path + deduplication + `indexed()` rules helper.
        let db_path = dir.path().join("index.db");
        let conn = rusqlite::Connection::open(&db_path).expect("open sqlite");
        conn.execute_batch(neodesk_indexer::store::SCHEMA).expect("init schema");
        let big_path = dir.path().join("docs/big.pdf");
        conn.execute("INSERT INTO meta (key, value) VALUES ('state', 'ready')", []).expect("ready");
        conn.execute(
            "INSERT INTO entries (path, name, lname, is_dir, mtime, depth) VALUES (?1, ?2, ?3, 0, 1700000000.0, 1)",
            rusqlite::params![big_path.to_string_lossy().as_ref(), "big.pdf", "big.pdf"],
        )
        .expect("insert entry");
        drop(conn);

        let indexed_search = Search {
            root: dir.path().to_path_buf(),
            query: "big".to_owned(),
            index: Some(db_path),
            show_hidden: false,
            show_dot_files: false,
        };
        let mut sources = Vec::new();
        let idx_count = indexed_search.run(&gio::Cancellable::new(), |items, src| {
            for item in items {
                sources.push((src, item.name));
            }
        });
        assert_eq!(idx_count, 1);
        assert_eq!(sources, vec![(Source::Index, "big.pdf".to_owned())]);

        let rules = neodesk_indexer::walker::Rules {
            roots: vec![dir.path().to_string_lossy().into_owned()],
            excluded: vec![dir.path().join("excluded").to_string_lossy().into_owned()],
        };
        assert!(indexed(&big_path, &rules));
        assert!(!indexed(&dir.path().join("excluded/a.txt"), &rules));
    }

    #[test]
    fn search_matches_desktop_shortcuts_by_shown_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("launcher-01.desktop"),
            "[Desktop Entry]\nType=Application\nName=Steam\nExec=/usr/bin/steam\nIcon=steam\n",
        )
        .unwrap();
        let search = Search {
            root: dir.path().to_path_buf(),
            query: "Steam".to_owned(),
            index: None,
            show_hidden: false,
            show_dot_files: false,
        };
        let mut found_names = Vec::new();
        let count = search.run(&gio::Cancellable::new(), |items, _| {
            found_names.extend(items.into_iter().map(|i| i.name));
        });
        assert_eq!((count, found_names), (1, vec!["Steam".to_owned()]));
    }
}
