// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The file index: an SQLite database (WAL, so searches read while the indexer writes) and its ranked search.
//!
//! Every write costs what it changes, not what the index holds: a path is found through the index on `path`, and a
//! row that is already right is not written again.
//!
//! A missing or corrupt database is rebuilt: [`Store::open`] moves a damaged file aside and starts empty, and the
//! index reports `building` until the first full scan finishes, so the launcher can say file search is not ready
//! instead of showing an empty result as if nothing matched.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::walker::Entry;

/// The index's file name in NeoDesk's cache folder.
pub const DB_NAME: &str = "file-index.db";
/// Rows fetched by LIKE before ranking.
pub const CANDIDATES: i64 = 600;
/// How many results a search returns by default.
pub const DEFAULT_LIMIT: usize = 40;
const WORD_BREAKS: &str = " -_.()[]";
const SECONDS_PER_DAY: f64 = 86400.0;
const RECENT_DAYS: f64 = 7.0;
const RECENT_BONUS: f64 = 10.0;
const MONTH_DAYS: f64 = 30.0;
const MONTH_BONUS: f64 = 5.0;
const DEPTH_PENALTY: f64 = 2.0;
const SCORE_EXACT: f64 = 100.0;
const SCORE_PREFIX: f64 = 85.0;
const SCORE_WORD_START: f64 = 60.0;
const SCORE_WORD_BOUNDARY: f64 = 50.0;
const SCORE_ANYWHERE: f64 = 30.0;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(1);
const DAMAGED_SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];
const CORRUPT_SUFFIX: &str = ".corrupt";
const QUICK_CHECK_OK: &str = "ok";

/// How much of the write-ahead log is kept on the disk: the first scan writes the whole index through it.
const LOG_KEPT_BYTES: i64 = 4 * 1024 * 1024;

/// The schema.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS entries (
    path   TEXT PRIMARY KEY,
    name   TEXT NOT NULL,
    lname  TEXT NOT NULL,
    is_dir INTEGER NOT NULL,
    mtime  REAL NOT NULL,
    depth  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";
/// Adds a row, or changes the one with its path where it is different.
const PUT: &str = "INSERT INTO entries VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (path) DO UPDATE SET \
     name = excluded.name, lname = excluded.lname, is_dir = excluded.is_dir, mtime = excluded.mtime, \
     depth = excluded.depth \
     WHERE lname <> excluded.lname OR is_dir <> excluded.is_dir OR mtime <> excluded.mtime OR depth <> excluded.depth";
const FIND: &str = "SELECT rowid FROM entries WHERE path = ?";
const REMOVE: &str = "DELETE FROM entries WHERE path = ?";
/// Removes everything below a folder: the paths between its first and its last possible one ([`below`]). A function
/// of `path` would have to look at every row.
const REMOVE_BELOW: &str = "DELETE FROM entries WHERE path > ? AND path < ?";

/// Whether the index can answer searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexState {
    /// A full scan is under way; results cannot be trusted.
    Building,
    /// The index is complete.
    Ready,
    /// There is no readable index.
    Missing,
}

impl IndexState {
    /// The value stored in the `meta` table.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::Ready => "ready",
            Self::Missing => "missing",
        }
    }
}

/// The index is missing, being rebuilt or unreadable; file results cannot be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexUnavailable(pub IndexState);

impl fmt::Display for IndexUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the file index is {}", self.0.as_str())
    }
}

impl std::error::Error for IndexUnavailable {}

/// One search result.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// How well it matched (higher is better).
    pub score: f64,
    /// Its full path.
    pub path: String,
    /// Its name.
    pub name: String,
    /// Whether it is a folder.
    pub is_dir: bool,
    /// Its modification time.
    pub mtime: f64,
}

/// Python's `str.lower()`: full Unicode lowercasing (the index's `lname` column and every query use it).
#[must_use]
pub fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// Python's `str.split()`: words separated by runs of whitespace, as `str.isspace` defines it.
#[must_use]
pub fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)).filter(|w| !w.is_empty()).collect()
}

/// Write access to the index (used by the indexer service only).
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    /// The file was damaged, moved aside and started again empty.
    pub rebuilt_from_corruption: bool,
}

impl Store {
    /// Open or create the database at `path`, rebuilding it if it is corrupt.
    ///
    /// # Errors
    /// The folder cannot be created, a damaged file cannot be moved aside, or a fresh database cannot be opened.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
        }
        let failed = match Self::connect(path) {
            Ok(conn) => return Ok(Self { conn, rebuilt_from_corruption: false }),
            Err((failed, _)) => failed,
        };
        // The damaged connection stays open while its files are moved aside: closing it first lets SQLite delete
        // a write-ahead log it cannot use, and the damaged files are kept whole, as the reference keeps them.
        for suffix in DAMAGED_SUFFIXES {
            let damaged = with_suffix(path, suffix);
            if damaged.exists() {
                let aside = with_suffix(&damaged, CORRUPT_SUFFIX);
                fs::rename(&damaged, &aside).map_err(|err| format!("{}: {err}", damaged.display()))?;
            }
        }
        drop(failed);
        let conn = Self::connect(path).map_err(|(_, err)| format!("{}: {err}", path.display()))?;
        Ok(Self { conn, rebuilt_from_corruption: true })
    }

    /// A healthy connection, or the open connection (if there is one) and why the database cannot be used.
    fn connect(path: &Path) -> Result<Connection, (Option<Connection>, rusqlite::Error)> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(|err| (None, err))?;
        match Self::prepare(&conn) {
            Ok(()) => Ok(conn),
            Err(err) => Err((Some(conn), err)),
        }
    }

    fn prepare(conn: &Connection) -> rusqlite::Result<()> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        conn.execute_batch("PRAGMA synchronous=NORMAL")?;
        conn.query_row(&format!("PRAGMA journal_size_limit={LOG_KEPT_BYTES}"), [], |_| Ok(()))?;
        conn.execute_batch(SCHEMA)?;
        let verdict: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if verdict == QUICK_CHECK_OK { Ok(()) } else { Err(rusqlite::Error::QueryReturnedNoRows) }
    }

    /// Record whether searches can be trusted.
    ///
    /// # Errors
    /// The database cannot be written.
    pub fn set_state(&mut self, state: IndexState) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("INSERT OR REPLACE INTO meta VALUES ('state', ?)", [state.as_str()])?;
        tx.commit()
    }

    /// Make the index hold exactly `entries`, in one transaction; returns how many there are. Only what is different
    /// is written.
    ///
    /// # Errors
    /// The database cannot be written (nothing is changed).
    pub fn replace_all(&mut self, entries: impl Iterator<Item = Entry>) -> rusqlite::Result<usize> {
        let tx = self.conn.transaction()?;
        let mut count = 0;
        {
            let mut gone: HashSet<i64> =
                tx.prepare("SELECT rowid FROM entries")?.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
            let (mut find, mut put) = (tx.prepare(FIND)?, tx.prepare(PUT)?);
            for entry in entries {
                if let Some(row) = find.query_row([&entry.path], |row| row.get(0)).optional()? {
                    gone.remove(&row);
                }
                put_entry(&mut put, &entry)?;
                count += 1;
            }
            let mut remove = tx.prepare("DELETE FROM entries WHERE rowid = ?")?;
            for row in gone {
                remove.execute([row])?;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    /// Write a batch of changes.
    ///
    /// `upserts` are added or updated, `removals` are removed with everything below them, and the contents of the
    /// `removals_below` folders are removed while the folders themselves stay.
    ///
    /// # Errors
    /// The database cannot be written (nothing is changed).
    pub fn apply<'a>(
        &mut self,
        upserts: impl Iterator<Item = &'a Entry>,
        removals: impl Iterator<Item = &'a String>,
        removals_below: impl Iterator<Item = &'a String>,
    ) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        {
            let (mut remove, mut remove_below) = (tx.prepare(REMOVE)?, tx.prepare(REMOVE_BELOW)?);
            for path in removals {
                remove.execute([path])?;
                remove_below.execute(below(path))?;
            }
            for folder in removals_below {
                remove_below.execute(below(folder))?;
            }
            let mut put = tx.prepare(PUT)?;
            for entry in upserts {
                put_entry(&mut put, entry)?;
            }
        }
        tx.commit()
    }

    /// (files, folders).
    ///
    /// # Errors
    /// The database cannot be read.
    pub fn counts(&self) -> rusqlite::Result<(i64, i64)> {
        let count = |is_dir: i64| {
            self.conn.query_row("SELECT count(*) FROM entries WHERE is_dir = ?", [is_dir], |row| row.get(0))
        };
        Ok((count(0)?, count(1)?))
    }
}

/// What every path below `folder` is between: SQLite compares text byte by byte, and `0` comes right after `/`.
fn below(folder: &str) -> [String; 2] {
    let folder = folder.trim_end_matches('/');
    [format!("{folder}/"), format!("{folder}0")]
}

fn put_entry(put: &mut rusqlite::Statement<'_>, entry: &Entry) -> rusqlite::Result<()> {
    put.execute(params![
        entry.path,
        entry.name,
        lower(&entry.name),
        i64::from(entry.is_dir),
        entry.mtime,
        entry.depth
    ])?;
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// How well a name matches: the whole name, then its start, then a word start, then anywhere.
#[must_use]
pub fn score(name: &str, words: &[&str], query: &str) -> f64 {
    let lname = lower(name);
    let after_first = lname.char_indices().nth(1).map_or("", |(i, _)| &lname[i..]);
    let stem =
        if after_first.contains('.') { lname.rsplit_once('.').map_or(lname.as_str(), |(s, _)| s) } else { &lname };
    if query == stem || query == lname {
        return SCORE_EXACT;
    }
    if lname.starts_with(query) {
        return SCORE_PREFIX;
    }
    let mut total = 0.0;
    for word in words {
        total += match lname.find(word) {
            Some(0) => SCORE_WORD_START,
            Some(index) if lname[..index].chars().next_back().is_some_and(|c| WORD_BREAKS.contains(c)) => {
                SCORE_WORD_BOUNDARY
            }
            _ => SCORE_ANYWHERE,
        };
    }
    #[allow(clippy::cast_precision_loss)] // a query has a handful of words
    let count = words.len() as f64;
    total / count
}

fn escape_like(word: &str) -> String {
    format!("%{}%", word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

/// Files and folders whose names contain every word of `query`, best first, scored at time `now` (Unix seconds).
///
/// # Errors
/// [`IndexUnavailable`] when the index is missing, unreadable or still being built.
pub fn search(db: &Path, query: &str, limit: usize, now: f64) -> Result<Vec<Hit>, IndexUnavailable> {
    let lowered = lower(query);
    let words = words(&lowered);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let missing = |_| IndexUnavailable(IndexState::Missing);
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(format!("file:{}?mode=ro", db.display()), flags).map_err(missing)?;
    conn.busy_timeout(READ_TIMEOUT).map_err(missing)?;
    let state: Option<String> = match conn.query_row("SELECT value FROM meta WHERE key = 'state'", [], |r| r.get(0)) {
        Ok(value) => Some(value),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(err) => return Err(missing(err)),
    };
    if state.as_deref() != Some(IndexState::Ready.as_str()) {
        return Err(IndexUnavailable(IndexState::Building));
    }
    let like = vec![r"lname LIKE ? ESCAPE '\'"; words.len()].join(" AND ");
    let sql = format!("SELECT path, name, is_dir, mtime, depth FROM entries WHERE {like} LIMIT ?");
    let mut values: Vec<rusqlite::types::Value> =
        words.iter().map(|w| rusqlite::types::Value::Text(escape_like(w))).collect();
    values.push(rusqlite::types::Value::Integer(CANDIDATES));
    let rows: Vec<(String, String, i64, f64, i64)> = conn
        .prepare(&sql)
        .and_then(|mut statement| {
            statement
                .query_map(rusqlite::params_from_iter(values), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect()
        })
        .map_err(missing)?;
    let joined = words.join(" ");
    let mut hits: Vec<Hit> = rows
        .into_iter()
        .map(|(path, name, is_dir, mtime, depth)| {
            let age_days = (now - mtime) / SECONDS_PER_DAY;
            let recency = if age_days < RECENT_DAYS {
                RECENT_BONUS
            } else if age_days < MONTH_DAYS {
                MONTH_BONUS
            } else {
                0.0
            };
            #[allow(clippy::cast_precision_loss)] // folder depths are small
            let penalty = DEPTH_PENALTY * depth as f64;
            Hit { score: score(&name, &words, &joined) + recency - penalty, path, name, is_dir: is_dir != 0, mtime }
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.name.chars().count().cmp(&b.name.chars().count()))
            .then_with(|| a.path.cmp(&b.path))
    });
    hits.truncate(limit);
    Ok(hits)
}

/// One entry found under a folder by name pattern ([`entries_under`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// Its full path.
    pub path: String,
    /// Its name.
    pub name: String,
    /// Whether it is a folder.
    pub is_dir: bool,
}

/// Every entry below `folder` (not `folder` itself) whose lowercased name matches the SQL `LIKE` pattern `like`
/// (`%` any run, `_` one character, `\` escapes), at most `limit`, in index order. File Explorer's search reads
/// the index this way (SRCH-01): the launcher's ranking is not used, File Explorer sorts its own results.
///
/// # Errors
/// [`IndexUnavailable`] when the index is missing, unreadable or still being built.
pub fn entries_under(db: &Path, folder: &str, like: &str, limit: usize) -> Result<Vec<Found>, IndexUnavailable> {
    let missing = |_| IndexUnavailable(IndexState::Missing);
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(format!("file:{}?mode=ro", db.display()), flags).map_err(missing)?;
    conn.busy_timeout(READ_TIMEOUT).map_err(missing)?;
    let state: Option<String> = match conn.query_row("SELECT value FROM meta WHERE key = 'state'", [], |r| r.get(0)) {
        Ok(value) => Some(value),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(err) => return Err(missing(err)),
    };
    if state.as_deref() != Some(IndexState::Ready.as_str()) {
        return Err(IndexUnavailable(IndexState::Building));
    }
    let base = folder.trim_end_matches('/');
    let prefix = format!("{}/%", base.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let sql =
        r"SELECT path, name, is_dir FROM entries WHERE path LIKE ? ESCAPE '\' AND lname LIKE ? ESCAPE '\' LIMIT ?";
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    conn.prepare(sql)
        .and_then(|mut statement| {
            statement
                .query_map(rusqlite::params![prefix, like, limit], |r| {
                    Ok(Found { path: r.get(0)?, name: r.get(1)?, is_dir: r.get::<_, i64>(2)? != 0 })
                })?
                .collect()
        })
        .map_err(missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_800_000_000.0;

    fn entry(path: &str, is_dir: bool, age_days: f64, depth: i64) -> Entry {
        let name = path.rsplit('/').next().unwrap().to_owned();
        Entry { path: path.to_owned(), name, is_dir, mtime: NOW - age_days * SECONDS_PER_DAY, depth }
    }

    #[test]
    fn entries_under_a_folder_match_a_name_pattern() {
        let dir = tempfile::tempdir().unwrap();
        let db = sample(dir.path());
        let found = entries_under(&db, "/h/a", "%report%", 100).unwrap();
        assert_eq!(
            found,
            [Found { path: "/h/a/b/c/report.txt".to_owned(), name: "report.txt".to_owned(), is_dir: false }]
        );
        let mut names: Vec<String> =
            entries_under(&db, "/h/", "%report%", 100).unwrap().into_iter().map(|f| f.name).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["Reports", "myreport.txt", "new_report.md", "old report final.docx", "report.pdf", "report.txt"]
        );
        assert_eq!(entries_under(&db, "/h", "a\\_b%", 100).unwrap().len(), 1, "an escaped _ is a literal underscore");
        assert_eq!(entries_under(&db, "/h", "%report%", 1).unwrap().len(), 1);
        assert!(entries_under(&db, "/h/report.pdf", "%", 10).unwrap().is_empty(), "nothing below a file");
        assert!(entries_under(&dir.path().join("none.db"), "/", "%", 1).is_err());
    }

    fn sample(dir: &Path) -> PathBuf {
        let path = dir.join("index.db");
        let mut store = Store::open(&path).unwrap();
        let entries = vec![
            entry("/h/report.pdf", false, 100.0, 0),
            entry("/h/old report final.docx", false, 100.0, 0),
            entry("/h/Reports", true, 100.0, 0),
            entry("/h/a/b/c/report.txt", false, 100.0, 3),
            entry("/h/myreport.txt", false, 100.0, 0),
            entry("/h/new_report.md", false, 2.0, 0),
            entry("/h/100%_done.txt", false, 100.0, 0),
            entry("/h/a_b.txt", false, 100.0, 0),
            entry("/h/axb.txt", false, 100.0, 0),
        ];
        assert_eq!(store.replace_all(entries.into_iter()).unwrap(), 9);
        store.set_state(IndexState::Ready).unwrap();
        path
    }

    fn names(db: &Path, query: &str) -> Vec<String> {
        search(db, query, DEFAULT_LIMIT, NOW).unwrap().into_iter().map(|h| h.name).collect()
    }

    #[test]
    fn ranking_prefers_exact_then_prefix_then_word_start() {
        let dir = tempfile::tempdir().unwrap();
        let db = sample(dir.path());
        let order = names(&db, "report");
        assert_eq!(order[..3], ["report.pdf", "report.txt", "Reports"]);
        let at = |n: &str| order.iter().position(|o| o == n).unwrap();
        assert!(at("new_report.md") < at("old report final.docx"), "recency bonus");
        assert!(at("old report final.docx") < at("myreport.txt"), "word start beats anywhere");
    }

    #[test]
    fn every_word_must_match_and_wildcards_are_literal() {
        let dir = tempfile::tempdir().unwrap();
        let db = sample(dir.path());
        assert_eq!(names(&db, "report final"), ["old report final.docx"]);
        assert_eq!(names(&db, "   "), Vec::<String>::new());
        assert_eq!(names(&db, "100%"), ["100%_done.txt"]);
        assert_eq!(names(&db, "a_b"), ["a_b.txt"]);
    }

    #[test]
    fn batch_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db = sample(dir.path());
        let mut store = Store::open(&db).unwrap();
        let added = [entry("/h/Reports/q1.xlsx", false, 100.0, 1)];
        store.apply(added.iter(), ["/h/report.pdf".to_owned()].iter(), [].iter()).unwrap();
        store.apply([].iter(), [].iter(), ["/h/Reports".to_owned()].iter()).unwrap();
        let mut found = names(&db, "q1");
        found.extend(names(&db, "report"));
        assert!(!found.contains(&"report.pdf".to_owned()));
        assert!(!found.contains(&"q1.xlsx".to_owned()));
        assert!(found.contains(&"Reports".to_owned()));
        assert_eq!(store.counts().unwrap(), (7, 1));
    }

    fn paths(store: &Store) -> Vec<String> {
        let mut statement = store.conn.prepare("SELECT path FROM entries ORDER BY path").unwrap();
        statement.query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn a_removed_folder_takes_only_what_is_below_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("index.db")).unwrap();
        let near = ["/h", "/h/a-b", "/h/a.txt", "/h/a0", "/h/aa/x", "/h/A/x"];
        let inside = ["/h/a/!", "/h/a/b", "/h/a/b/c", "/h/a/é", "/h/a/\u{10ffff}"];
        let all = || ["/h/a"].iter().chain(&near).chain(&inside).map(|path| entry(path, false, 1.0, 0));
        let mut sorted = near.map(str::to_owned);
        sorted.sort_unstable();

        store.replace_all(all()).unwrap();
        store.apply([].iter(), ["/h/a".to_owned()].iter(), [].iter()).unwrap();
        assert_eq!(paths(&store), sorted);
        store.replace_all(all()).unwrap();
        store.apply([].iter(), [].iter(), ["/h/a".to_owned()].iter()).unwrap();
        let mut with_folder = [sorted.as_slice(), &["/h/a".to_owned()]].concat();
        with_folder.sort_unstable();
        assert_eq!(paths(&store), with_folder);
        store.apply([].iter(), [].iter(), ["/".to_owned()].iter()).unwrap();
        assert_eq!(paths(&store), [""; 0], "everything is below the root folder");
    }

    #[test]
    fn a_change_does_not_read_the_whole_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("index.db")).unwrap();
        for sql in [FIND, REMOVE, REMOVE_BELOW] {
            let mut statement = store.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let values = vec!["x"; statement.parameter_count()];
            let steps: Vec<String> = statement
                .query_map(rusqlite::params_from_iter(values), |row| row.get("detail"))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(steps.iter().all(|step| step.starts_with("SEARCH")), "{sql}: {steps:?}");
        }
    }

    #[test]
    fn a_scan_writes_only_what_is_different() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("index.db")).unwrap();
        let first = [entry("/h/a", true, 5.0, 0), entry("/h/a/b.txt", false, 5.0, 1), entry("/h/c.txt", false, 5.0, 0)];
        assert_eq!(store.replace_all(first.clone().into_iter()).unwrap(), 3);
        let written = store.conn.total_changes();
        assert_eq!(store.replace_all(first.clone().into_iter()).unwrap(), 3);
        store.apply(first.iter(), [].iter(), [].iter()).unwrap();
        assert_eq!(store.conn.total_changes(), written, "nothing changed");

        let second = [first[0].clone(), entry("/h/c.txt", false, 1.0, 0), entry("/h/d.txt", false, 5.0, 0)];
        assert_eq!(store.replace_all(second.into_iter()).unwrap(), 3);
        assert_eq!(store.conn.total_changes(), written + 3, "one changed, one new, one gone");
        assert_eq!(paths(&store), ["/h/a", "/h/c.txt", "/h/d.txt"]);
        let mtime: f64 =
            store.conn.query_row("SELECT mtime FROM entries WHERE path = '/h/c.txt'", [], |row| row.get(0)).unwrap();
        assert!((mtime - (NOW - SECONDS_PER_DAY)).abs() < f64::EPSILON);
    }

    #[test]
    fn an_index_being_built_or_missing_is_unavailable_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        assert_eq!(search(&path, "x", 1, NOW), Err(IndexUnavailable(IndexState::Missing)));
        Store::open(&path).unwrap().set_state(IndexState::Building).unwrap();
        let unavailable = search(&path, "x", 1, NOW).unwrap_err();
        assert_eq!(unavailable, IndexUnavailable(IndexState::Building));
        assert_eq!(unavailable.to_string(), "the file index is building");
        assert_eq!(search(&path, " ", 1, NOW), Ok(vec![]), "no words: nothing to look for");
    }

    #[test]
    fn a_corrupt_index_is_moved_aside_and_started_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        fs::write(&path, b"this is not a database at all, not even close........................").unwrap();
        fs::write(dir.path().join("index.db-wal"), b"junk").unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.rebuilt_from_corruption);
        assert!(dir.path().join("index.db.corrupt").exists());
        assert!(dir.path().join("index.db-wal.corrupt").exists());
        assert_eq!(store.counts().unwrap(), (0, 0));
        drop(store);
        assert!(!Store::open(&path).unwrap().rebuilt_from_corruption, "a healthy index is kept");
    }

    #[test]
    fn scores_follow_the_reference() {
        assert!((score("Report.PDF", &["report"], "report") - SCORE_EXACT).abs() < f64::EPSILON);
        assert!((score(".bashrc", &[".bashrc"], ".bashrc") - SCORE_EXACT).abs() < f64::EPSILON);
        assert!((score("reports", &["report"], "report") - SCORE_PREFIX).abs() < f64::EPSILON);
        assert!((score("a-plan b", &["plan", "b"], "plan b") - SCORE_WORD_BOUNDARY).abs() < f64::EPSILON);
        assert!((score("xplan", &["plan"], "plan") - SCORE_ANYWHERE).abs() < f64::EPSILON);
        assert_eq!(words(" a\u{1f}b\u{a0}c  "), ["a", "b", "c"]);
    }
}
