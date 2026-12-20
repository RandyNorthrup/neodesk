// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Which files and folders are indexed, and walking a folder tree under those rules.
//!
//! Indexed: everything below the indexed folders except
//!  - hidden names (starting with "."), as Finder and Spotlight hide them;
//!  - names that are not UTF-8: the index stores text, and one such name used to stop the whole scan;
//!  - dependency and cache folders by name (`node_modules`, `__pycache__`, `site-packages`);
//!  - generated build output, recognised by the marker files build tools leave in it (`CACHEDIR.TAG`, the standard
//!    cache-directory tag; `build.ninja`; `CMakeCache.txt`; `pyvenv.cfg` for virtualenvs): the folder itself is
//!    listed, its contents are not;
//!  - configured exclusions (whole subtrees).
//!
//! Paths are kept as the text Python's `str(path)` and `os.path.join` give, because they are the index's keys and
//! the Python launcher reads them.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use neodesk_core::config::{self, Config, ConfigError};

/// Folders whose contents are never indexed (the folder itself is).
pub const SKIP_NAMES: &[&str] = &["node_modules", "__pycache__", "site-packages"];
/// Files that mark their folder as generated build output.
pub const SKIP_MARKERS: &[&str] = &["CACHEDIR.TAG", "build.ninja", "CMakeCache.txt", "pyvenv.cfg"];
const SEP: char = '/';
const NANOS_PER_SECOND: f64 = 1e-9;

/// One indexed file or folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Its full path.
    pub path: String,
    /// Its name.
    pub name: String,
    /// Whether it is a folder (symbolic links are not).
    pub is_dir: bool,
    /// Its modification time, as Python's `st_mtime` gives it.
    pub mtime: f64,
    /// Folders below the indexed root it was found under.
    pub depth: i64,
}

/// The roots to index and the subtrees to leave out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rules {
    /// The indexed folders, in the config's order (as `str(Path)`).
    pub roots: Vec<String>,
    /// Absolute, normalised paths left out with everything inside.
    pub excluded: Vec<String>,
}

fn under(path: &str, folder: &str) -> bool {
    path == folder || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with(SEP))
}

impl Rules {
    /// Whether `path` is an excluded folder or inside one.
    #[must_use]
    pub fn is_excluded(&self, path: &str) -> bool {
        self.excluded.iter().any(|ex| under(path, ex))
    }

    /// The indexed root containing `path` (the first, when roots overlap).
    #[must_use]
    pub fn root_of(&self, path: &str) -> Option<&str> {
        self.roots.iter().find(|root| under(path, root)).map(String::as_str)
    }
}

/// The index rules the config gives.
///
/// # Errors
/// A configured folder is neither absolute nor `~`-based.
pub fn rules_from(cfg: &Config, home: &Path) -> Result<Rules, ConfigError> {
    let text = |path: &Path| path.to_string_lossy().into_owned(); // the config and HOME are UTF-8 text
    let mut roots = Vec::new();
    for folder in &cfg.search.indexed_folders {
        roots.push(pathlib_str(&text(&config::expand_home(folder, home)?)));
    }
    let mut excluded = Vec::new();
    for folder in &cfg.search.excluded_folders {
        let path = normpath(&text(&config::expand_home(folder, home)?));
        if !excluded.contains(&path) {
            excluded.push(path); // a frozenset in the reference
        }
    }
    Ok(Rules { roots, excluded })
}

/// The leading slashes POSIX keeps: one, or exactly two (three or more mean one).
fn root_slashes(path: &str) -> &'static str {
    if path.starts_with("//") && !path.starts_with("///") {
        "//"
    } else if path.starts_with(SEP) {
        "/"
    } else {
        ""
    }
}

/// An absolute path as Python's `str(pathlib.Path(path))` writes it: repeated slashes and `.` parts dropped.
#[must_use]
pub fn pathlib_str(path: &str) -> String {
    let parts: Vec<&str> = path.split(SEP).filter(|p| !p.is_empty() && *p != ".").collect();
    let joined = format!("{}{}", root_slashes(path), parts.join("/"));
    if joined.is_empty() { ".".to_owned() } else { joined }
}

/// A path as Python's `os.path.normpath` writes it: also resolving `..`.
#[must_use]
pub fn normpath(path: &str) -> String {
    let slashes = root_slashes(path);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(SEP).filter(|p| !p.is_empty() && *p != ".") {
        if part != ".." || (slashes.is_empty() && parts.last().is_none_or(|last| *last == "..")) {
            parts.push(part);
        } else if parts.last().is_some_and(|last| *last != "..") {
            parts.pop();
        }
    }
    let joined = format!("{slashes}{}", parts.join("/"));
    if joined.is_empty() { ".".to_owned() } else { joined }
}

/// `os.path.join(folder, name)`.
#[must_use]
pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() || folder.ends_with(SEP) { format!("{folder}{name}") } else { format!("{folder}/{name}") }
}

/// `os.path.basename` and `os.path.dirname`.
#[must_use]
pub fn split(path: &str) -> (&str, &str) {
    match path.rfind(SEP) {
        None => ("", path),
        Some(i) => {
            let head = &path[..=i];
            let trimmed = head.trim_end_matches(SEP);
            (if trimmed.is_empty() { head } else { trimmed }, &path[i + 1..])
        }
    }
}

/// Whether a name may be indexed at all (hidden names are not).
#[must_use]
pub fn indexable(name: &str) -> bool {
    !name.starts_with('.')
}

/// Whether to index inside a folder, given the names it contains.
#[must_use]
pub fn descend<'a>(path: &str, mut names: impl Iterator<Item = &'a str>, rules: &Rules) -> bool {
    !SKIP_NAMES.contains(&split(path).1) && !rules.is_excluded(path) && !names.any(|n| SKIP_MARKERS.contains(&n))
}

/// The modification time as Python's `os.stat_result.st_mtime` computes it (`sec + nsec * 1e-9`).
#[must_use]
#[allow(clippy::cast_precision_loss)] // the reference makes the same conversion to a double
pub fn mtime_of(meta: &fs::Metadata) -> f64 {
    meta.mtime() as f64 + meta.mtime_nsec() as f64 * NANOS_PER_SECOND
}

/// The Entry for `path` found under `root`.
#[must_use]
pub fn make_entry(path: &str, is_dir: bool, mtime: f64, root: &str) -> Entry {
    let below = path.get(root.len()..).unwrap_or_default();
    let separators = i64::try_from(below.matches(SEP).count()).unwrap_or(i64::MAX);
    Entry { path: path.to_owned(), name: split(path).1.to_owned(), is_dir, mtime, depth: separators - 1 }
}

/// One child of a folder being walked.
struct Child {
    path: String,
    name: String,
    entry: fs::DirEntry,
}

/// Indexable, non-excluded entries of `folder`; None if it cannot be read.
fn children(folder: &str, rules: &Rules) -> Option<Vec<Child>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).ok()? {
        let entry = entry.ok()?;
        let Ok(name) = entry.file_name().into_string() else { continue }; // not UTF-8: cannot be indexed
        if !indexable(&name) {
            continue;
        }
        let path = join(folder, &name);
        if !rules.excluded.is_empty() && rules.is_excluded(&path) {
            continue;
        }
        found.push(Child { path, name, entry });
    }
    Some(found)
}

/// The entries below one or more folders (not the folders themselves), yielded as they are found so a large tree
/// is never held in memory at once; the folders descended into are collected in [`Walk::folders`].
///
/// `enter` is called with each folder before it is read, so a watch set up there misses no change the listing
/// does not already hold (a folder entered and then found to be build output is not added to `folders`).
pub struct Walk<'a, E: FnMut(&str)> {
    rules: &'a Rules,
    enter: E,
    /// The (top, root) pairs still to walk.
    tops: std::vec::IntoIter<(String, String)>,
    top: String,
    root: String,
    stack: Vec<String>,
    pending: std::vec::IntoIter<Child>,
    /// The folders descended into so far (they are the ones to watch).
    pub folders: Vec<String>,
}

impl<'a, E: FnMut(&str)> Walk<'a, E> {
    /// Walk `top`, found under the indexed `root`.
    #[must_use]
    pub fn new(top: &str, root: &str, rules: &'a Rules, enter: E) -> Self {
        Self::of(vec![(top.to_owned(), root.to_owned())], rules, enter)
    }

    /// Walk every indexed root in turn.
    #[must_use]
    pub fn roots(rules: &'a Rules, enter: E) -> Self {
        Self::of(rules.roots.iter().map(|r| (r.clone(), r.clone())).collect(), rules, enter)
    }

    fn of(tops: Vec<(String, String)>, rules: &'a Rules, enter: E) -> Self {
        Self {
            rules,
            enter,
            tops: tops.into_iter(),
            top: String::new(),
            root: String::new(),
            stack: Vec::new(),
            pending: Vec::new().into_iter(),
            folders: Vec::new(),
        }
    }

    /// Start on the next top folder; false when there is none.
    fn next_top(&mut self) -> bool {
        let Some((top, root)) = self.tops.next() else { return false };
        if top == root || Self::listed_descends(&top, self.rules) {
            self.stack.push(top.clone());
        }
        self.top = top;
        self.root = root;
        true
    }

    /// Whether to walk into `top` at all: every name it holds (hidden ones too) is checked for build markers.
    fn listed_descends(top: &str, rules: &Rules) -> bool {
        let Ok(listing) = fs::read_dir(top) else { return false };
        let mut names = HashSet::new();
        for entry in listing {
            let Ok(entry) = entry else { return false };
            if let Ok(name) = entry.file_name().into_string() {
                names.insert(name);
            }
        }
        descend(top, names.iter().map(String::as_str), rules)
    }
}

impl<E: FnMut(&str)> Iterator for Walk<'_, E> {
    type Item = Entry;

    fn next(&mut self) -> Option<Entry> {
        loop {
            for child in self.pending.by_ref() {
                let Ok(kind) = child.entry.file_type() else { continue };
                let Ok(meta) = child.entry.metadata() else { continue };
                let is_dir = kind.is_dir();
                let entry = make_entry(&child.path, is_dir, mtime_of(&meta), &self.root);
                if is_dir {
                    self.stack.push(child.path);
                }
                return Some(entry);
            }
            let Some(folder) = self.stack.pop() else {
                if self.next_top() {
                    continue;
                }
                return None;
            };
            if folder != self.top && SKIP_NAMES.contains(&split(&folder).1) {
                continue; // never descended into, whatever it holds: not read, not entered
            }
            (self.enter)(&folder);
            let Some(found) = children(&folder, self.rules) else { continue };
            if folder != self.top && !descend(&folder, found.iter().map(|c| c.name.as_str()), self.rules) {
                continue;
            }
            self.folders.push(folder);
            self.pending = found.into_iter();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn build(root: &Path, files: &[&str]) {
        for rel in files {
            let path = root.join(rel);
            fs::create_dir_all(if rel.ends_with('/') { path.clone() } else { path.parent().unwrap().to_owned() })
                .unwrap();
            if !rel.ends_with('/') {
                fs::write(path, "x").unwrap();
            }
        }
    }

    fn walk_all(root: &Path, excluded: &[PathBuf]) -> (HashSet<String>, Vec<String>) {
        let top = root.to_str().unwrap();
        let rules = Rules {
            roots: vec![top.to_owned()],
            excluded: excluded.iter().map(|p| p.to_str().unwrap().to_owned()).collect(),
        };
        let mut walk = Walk::new(top, top, &rules, |_| {});
        let found = walk.by_ref().map(|e| e.path[top.len() + 1..].to_owned()).collect();
        (found, walk.folders)
    }

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        build(
            dir.path(),
            &[
                "notes.md",
                ".hidden",
                ".config/app.conf",
                "docs/report.pdf",
                "docs/.secret",
                "code/app/node_modules/lib/index.js",
                "code/app/main.py",
                "code/app/__pycache__/main.pyc",
                "venv/pyvenv.cfg",
                "venv/lib/site-packages/pkg.py",
                "build/CACHEDIR.TAG",
                "build/out.o",
                "cmake/CMakeCache.txt",
                "cmake/obj.o",
                "ninja/build.ninja",
                "private/diary.txt",
                "go/pkg/mod/x.go",
            ],
        );
        dir
    }

    #[test]
    fn hidden_dependency_and_build_output_are_left_out() {
        let dir = tree();
        let (found, _) = walk_all(dir.path(), &[]);
        for wanted in ["notes.md", "docs", "docs/report.pdf", "code/app/main.py", "private/diary.txt"] {
            assert!(found.contains(wanted), "{wanted}");
        }
        assert!(!found.iter().any(|f| f.split('/').any(|part| part.starts_with('.'))));
        assert!(found.contains("code/app/node_modules"), "the dependency folder itself is listed");
        assert!(!found.contains("code/app/node_modules/lib"));
        assert!(!found.contains("code/app/__pycache__/main.pyc"));
        for marker_folder in ["venv", "build", "cmake", "ninja"] {
            assert!(found.contains(marker_folder), "{marker_folder} itself is listed");
            assert!(!found.iter().any(|f| f.starts_with(&format!("{marker_folder}/"))), "{marker_folder} contents");
        }
    }

    #[test]
    fn configured_exclusions_drop_whole_subtrees() {
        let dir = tree();
        let (found, folders) = walk_all(dir.path(), &[dir.path().join("private"), dir.path().join("go/pkg/mod")]);
        assert!(!found.iter().any(|f| f == "private" || f.starts_with("private/")), "the folder itself is left out");
        assert!(!found.contains("go/pkg/mod/x.go"));
        assert!(!folders.contains(&dir.path().join("private").to_str().unwrap().to_owned()));
    }

    #[test]
    fn walked_folders_are_reported_for_watching() {
        let dir = tree();
        let (_, folders) = walk_all(dir.path(), &[]);
        let path = |rel: &str| dir.path().join(rel).to_str().unwrap().trim_end_matches('/').to_owned();
        assert!(folders.contains(&path("")));
        assert!(folders.contains(&path("docs")));
        assert!(!folders.contains(&path("build")), "build output is not watched");
    }

    #[test]
    fn depth_counts_folders_below_the_root() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), &["a.txt", "x/y/b.txt"]);
        let top = dir.path().to_str().unwrap();
        let rules = Rules { roots: vec![top.to_owned()], excluded: vec![] };
        let depths: Vec<(String, i64)> = Walk::new(top, top, &rules, |_| {}).map(|e| (e.name, e.depth)).collect();
        let mut depths = depths;
        depths.sort();
        let expected = [("a.txt", 0), ("b.txt", 2), ("x", 0), ("y", 1)];
        assert_eq!(depths, expected.map(|(n, d)| (n.to_owned(), d)));
    }

    #[test]
    fn walking_a_new_build_folder_yields_nothing() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), &["proj/build/CACHEDIR.TAG", "proj/build/out.o"]);
        let top = dir.path().to_str().unwrap();
        let rules = Rules { roots: vec![top.to_owned()], excluded: vec![] };
        let build = dir.path().join("proj/build");
        let mut walk = Walk::new(build.to_str().unwrap(), top, &rules, |_| {});
        assert_eq!(walk.next(), None);
        assert_eq!(walk.folders, Vec::<String>::new());
    }

    #[test]
    fn names_that_are_not_utf8_are_skipped_not_fatal() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), &["ok.txt"]);
        fs::write(dir.path().join(std::ffi::OsStr::from_bytes(b"bad\xff.txt")), "x").unwrap();
        let (found, _) = walk_all(dir.path(), &[]);
        assert_eq!(found, HashSet::from(["ok.txt".to_owned()]));
    }

    #[test]
    fn each_folder_is_entered_before_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), &["a/x.txt", "build/CACHEDIR.TAG", "node_modules/m/y.js", ".hidden/z"]);
        let top = dir.path().to_str().unwrap().to_owned();
        let rules = Rules { roots: vec![top.clone()], excluded: vec![] };
        let late = dir.path().join("a/late.txt");
        let mut entered = Vec::new();
        let mut walk = Walk::roots(&rules, |folder| {
            entered.push(folder.to_owned());
            if folder.ends_with("/a") {
                fs::write(&late, "x").unwrap(); // created after entering, before reading: listed
            }
        });
        let found: HashSet<String> = walk.by_ref().map(|e| e.name).collect();
        let mut folders = walk.folders;
        assert!(found.contains("late.txt"));
        entered.sort();
        folders.sort();
        assert_eq!(entered, [top.clone(), format!("{top}/a"), format!("{top}/build")], "build is read to find out");
        assert_eq!(folders, [top.clone(), format!("{top}/a")]);
    }

    #[test]
    fn root_lookup_and_exclusion_matching() {
        let rules = Rules { roots: vec!["/h".into(), "/data".into()], excluded: vec!["/h/private".into()] };
        assert_eq!(rules.root_of("/h/a"), Some("/h"));
        assert_eq!(rules.root_of("/data"), Some("/data"));
        assert_eq!(rules.root_of("/hx/a"), None);
        assert!(rules.is_excluded("/h/private/x"));
        assert!(!rules.is_excluded("/h/privateer"));
    }

    #[test]
    fn paths_are_written_as_python_writes_them() {
        assert_eq!(pathlib_str("/home/u//Music/./x/"), "/home/u/Music/x");
        assert_eq!(pathlib_str("//net/a"), "//net/a");
        assert_eq!(pathlib_str("///net/a"), "/net/a");
        assert_eq!(pathlib_str("/a/../b"), "/a/../b");
        assert_eq!(normpath("/a/../b/./c//"), "/b/c");
        assert_eq!(normpath("/../x"), "/x");
        assert_eq!(normpath("//a/.."), "//");
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/h", "a"), "/h/a");
        assert_eq!(split("/h/a"), ("/h", "a"));
        assert_eq!(split("/a"), ("/", "a"));
    }
}
