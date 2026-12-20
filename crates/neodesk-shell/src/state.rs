// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Per-user records that are state, not configuration: favourite apps and how often each result was opened.
//!
//! Both files are shared with the Python implementation while it exists, so they are read as it reads them
//! (anything unreadable is "none yet") and written as `json.dumps` writes them, through a finished copy renamed over
//! the file.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use neodesk_core::pyjson::{self, Style};
use serde_json::{Map, Value};

/// The favourites file in the state folder.
pub const FAVORITES_FILE: &str = "favorites.json";
/// The usage file in the state folder.
pub const USAGE_FILE: &str = "usage.json";
/// More entries than this and the usage record is trimmed...
pub const USAGE_MAX_ENTRIES: usize = 2000;
/// ...to the most used this many.
pub const USAGE_KEEP: usize = 1500;
/// The ranking bonus never exceeds this.
pub const USAGE_CAP: f64 = 30.0;
/// The bonus per doubling of the count.
pub const USAGE_WEIGHT: f64 = 8.0;

/// `path.with_suffix(".tmp")`, where a finished copy is written before it replaces the file.
fn temporary(path: &Path) -> PathBuf {
    path.with_extension("tmp")
}

fn save(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temp = temporary(path);
    fs::write(&temp, text)?;
    fs::rename(&temp, path)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// The current time, in Unix seconds.
#[must_use]
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

/// The set of favourite app ids, saved on every change.
#[derive(Debug, Clone)]
pub struct Favorites {
    path: PathBuf,
    /// The ids, in the order they were added.
    pub ids: Vec<String>,
}

impl Favorites {
    /// Read the favourites at `path` (missing or unreadable: none).
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        let ids = match read_json(&path) {
            Some(Value::Array(items)) => items.into_iter().filter_map(|i| i.as_str().map(str::to_owned)).collect(),
            _ => Vec::new(),
        };
        Self { path, ids }
    }

    /// Whether `app_id` is a favourite.
    #[must_use]
    pub fn contains(&self, app_id: &str) -> bool {
        self.ids.iter().any(|id| id == app_id)
    }

    /// Add or remove `app_id`; returns whether it is now a favourite.
    ///
    /// # Errors
    /// The file could not be saved.
    pub fn toggle(&mut self, app_id: &str) -> io::Result<bool> {
        if let Some(index) = self.ids.iter().position(|id| id == app_id) {
            self.ids.remove(index);
        } else {
            self.ids.push(app_id.to_owned());
        }
        self.save()?;
        Ok(self.contains(app_id))
    }

    /// Forget `app_id` (it was uninstalled).
    ///
    /// # Errors
    /// The file could not be saved.
    pub fn discard(&mut self, app_id: &str) -> io::Result<()> {
        if let Some(index) = self.ids.iter().position(|id| id == app_id) {
            self.ids.remove(index);
            self.save()?;
        }
        Ok(())
    }

    fn save(&self) -> io::Result<()> {
        let list = Value::Array(self.ids.iter().cloned().map(Value::String).collect());
        save(&self.path, &pyjson::dumps(&list, Style::default()))
    }
}

/// Python's `isinstance(v, int)` for a decoded JSON value (a bool is an int there), as an integer.
fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) if !number.is_f64() => number.as_i64(),
        _ => None,
    }
}

/// Python's `isinstance(v, (int, float))` for a decoded JSON value, as a float.
fn python_number(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
}

/// How often and when each result was opened (persisted as JSON in the state folder).
///
/// Entries keep the values they were read with (an untouched `true` count is written back as `true`, a whole-second
/// time as a whole number), as the reference kept them.
#[derive(Debug, Clone)]
pub struct Usage {
    path: PathBuf,
    counts: Vec<(String, Value)>,
    last: Vec<(String, Value)>,
    index: HashMap<String, usize>,
}

impl Usage {
    /// Read the record at `path` (missing or unreadable means none yet).
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        let data = read_json(&path).unwrap_or_else(|| Value::Object(Map::new()));
        let data = match data {
            Value::Object(map) if !map.contains_key("counts") => {
                let mut wrapped = Map::new();
                wrapped.insert("counts".to_owned(), Value::Object(map)); // the first format kept counts only
                Value::Object(wrapped)
            }
            other => other,
        };
        let section = |name: &str| data.get(name).and_then(Value::as_object).cloned().unwrap_or_default();
        let counts: Vec<(String, Value)> =
            section("counts").into_iter().filter(|(_, v)| python_int(v).is_some()).collect();
        let last = section("last").into_iter().filter(|(_, v)| python_number(v).is_some()).collect();
        let mut usage = Self { path, counts, last, index: HashMap::new() };
        usage.reindex();
        usage
    }

    fn reindex(&mut self) {
        self.index = self.counts.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)).collect();
    }

    /// How often `key` was opened.
    #[must_use]
    pub fn count(&self, key: &str) -> i64 {
        self.index.get(key).and_then(|&i| python_int(&self.counts[i].1)).unwrap_or(0)
    }

    /// When `key` was last opened (0 for never).
    #[must_use]
    pub fn last_used(&self, key: &str) -> f64 {
        self.last.iter().find(|(k, _)| k == key).and_then(|(_, t)| python_number(t)).unwrap_or(0.0)
    }

    /// Ranking bonus for a result opened before.
    #[must_use]
    pub fn boost(&self, key: &str) -> f64 {
        let count = self.count(key);
        if count == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)] // a count of opens
        let opens = count as f64;
        USAGE_CAP.min(USAGE_WEIGHT * (1.0 + opens).log2())
    }

    /// Count one more use at `now` (Unix seconds) and save (keeping the file small).
    ///
    /// # Errors
    /// The file could not be saved.
    pub fn record(&mut self, key: &str, now: f64) -> io::Result<()> {
        let opened = self.count(key) + 1;
        if let Some(&i) = self.index.get(key) {
            self.counts[i].1 = Value::from(opened);
        } else {
            self.counts.push((key.to_owned(), Value::from(opened)));
            self.index.insert(key.to_owned(), self.counts.len() - 1);
        }
        match self.last.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = Value::from(now),
            None => self.last.push((key.to_owned(), Value::from(now))),
        }
        if self.counts.len() > USAGE_MAX_ENTRIES {
            self.counts.sort_by_key(|(_, n)| -python_int(n).unwrap_or(0)); // stable, as sorted() is
            self.counts.truncate(USAGE_KEEP);
            self.reindex();
            let kept = &self.index;
            self.last.retain(|(k, _)| kept.contains_key(k));
        }
        let to_object = |pairs: Vec<(String, Value)>| Value::Object(pairs.into_iter().collect());
        let counts = to_object(self.counts.clone());
        let last = to_object(self.last.clone());
        let record = to_object(vec![("counts".to_owned(), counts), ("last".to_owned(), last)]);
        save(&self.path, &pyjson::dumps(&record, Style::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favourites_toggle_and_persist_as_a_json_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join(FAVORITES_FILE);
        let mut favorites = Favorites::new(path.clone());
        assert!(favorites.toggle("a.desktop").unwrap());
        assert!(favorites.toggle("b.desktop").unwrap());
        assert!(!favorites.toggle("a.desktop").unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"["b.desktop"]"#);
        favorites.discard("b.desktop").unwrap();
        assert_eq!(Favorites::new(path).ids, Vec::<String>::new());
    }

    #[test]
    fn usage_reads_both_formats_and_boosts_with_a_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(USAGE_FILE);
        fs::write(&path, r#"{"app:a": 3, "app:b": 1.5, "app:c": true}"#).unwrap();
        let usage = Usage::new(path.clone());
        assert_eq!(usage.count("app:a"), 3);
        assert_eq!(usage.count("app:b"), 0, "a float is not a count");
        assert_eq!(usage.count("app:c"), 1, "true is an int to Python");
        assert!((usage.boost("app:a") - 16.0).abs() < 1e-12);
        fs::write(&path, "not json").unwrap();
        let mut fresh = Usage::new(path.clone());
        assert_eq!(fresh.boost("app:a"), 0.0);
        fresh.record("app:é", 12.5).unwrap();
        let expected = "{\"counts\": {\"app:\\u00e9\": 1}, \"last\": {\"app:\\u00e9\": 12.5}}";
        assert_eq!(fs::read_to_string(&path).unwrap(), expected, "ASCII only, as json.dumps writes it");
    }
}
