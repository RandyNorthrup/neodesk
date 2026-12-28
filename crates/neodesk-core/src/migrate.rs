// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Move from legacy desktop-menus / Waybar / Thunar setups to NeoDesk, and roll back cleanly.
//!
//! Every edited or moved file is first backed up next to itself, and a JSON manifest in `$XDG_STATE_HOME/neodesk/`
//! records exact line-level hunks and SHA-256 digests so `--rollback` reverses only NeoDesk's changes while keeping
//! later user edits intact, and restores untouched files byte-for-byte.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::Value as JsonValue;

use crate::config::{self, Config, Value as ConfigValue};
use crate::paths::{APP_NAME, CONFIG_FILE_NAME, XdgDirs};

/// Backup suffix for the core migration (`neodesk migrate`).
pub const BACKUP: &str = ".before-neodesk";
/// Manifest file for the core migration.
pub const MANIFEST: &str = "migration.json";
const REPLACED_UNITS: &[&str] = &["password-agent", "captive-portal", "file-index"];
const NEODESK_UNITS: &[&str] = &["neodesk-warm", "neodesk-indexer"];
const REPLACED_SCRIPTS: &[&str] = &["launcher", "captive-portal-helper"];
const NEODESK_LAUNCHER: &str = r#"hl.dsp.exec_cmd("neodesk launcher")"#;

/// Backup suffix for the bar migration (`neodesk migrate --bar`).
pub const BAR_BACKUP: &str = ".before-neodesk-bar";
/// Manifest file for the bar migration.
pub const BAR_MANIFEST: &str = "bar-migration.json";
const BAR_UNIT: &str = "neodesk-bar";
const WAYBAR_ITEMS: &[(&str, &str)] = &[
    ("clock", "clock"),
    ("bluetooth", "bluetooth"),
    ("network", "network"),
    ("pulseaudio", "volume"),
    ("battery", "battery"),
];
const BUILT_IN_FLYOUTS: &[&str] = &["clock-menu", "bt-menu", "wifi-menu", "audio-menu", "battery-menu"];
const PREVIEW_KEYS: &[(&str, &str)] = &[
    ("width", "preview_width"),
    ("wallpaper", "preview_wallpaper"),
    ("wallpaper-fit", "preview_wallpaper_fit"),
    ("background", "preview_background"),
];

/// Backup suffix for the desktop migration (`neodesk migrate --desktop`).
pub const DESKTOP_BACKUP: &str = ".before-neodesk-desktop";
/// Manifest file for the desktop migration.
pub const DESKTOP_MANIFEST: &str = "desktop-migration.json";
const PROTOTYPE_UNITS: &[&str] = &["desktop-osd", "desktop-menus"];
const PROTOTYPE_SCRIPTS: &[&str] = &["osd", "power-menu", "window-switcher", "image-viewer"];
const PROTOTYPE_VIEWER: &str = "local.ImageViewer.desktop";
const NEODESK_VIEWER: &str = "org.neodesk.ImageViewer.desktop";

/// Backup suffix for the File Explorer migration (`neodesk migrate --explorer`).
pub const EXPLORER_BACKUP: &str = ".before-neodesk-explorer";
/// Manifest file for the File Explorer migration.
pub const EXPLORER_MANIFEST: &str = "explorer-migration.json";
const EXPLORER_UNIT: &str = "neodesk-explorer";
const EXPLORER_ENTRY: &str = "org.neodesk.FileExplorer.desktop";
const EXPLORER_COMMAND: &str = "neodesk explorer";
const THUNAR_ENTRIES: &[&str] = &["thunar.desktop", "Thunar.desktop"];
const FILE_MANAGER_NAME: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_SERVICE: &str = "[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=/usr/bin/neodesk-explorer\nSystemdService=neodesk-explorer.service\n";
const EXPLORER_KEY: &str = "SUPER + E";
const FOLDERS_KEY: &str = "SUPER + F";
const EXPLORER_BIND: &str = "hl.bind(\"SUPER + E\", hl.dsp.exec_cmd(\"neodesk explorer\"))  -- File Explorer\n";
const DEFAULT_SECTION: &str = "[Default Applications]";
const ADDED_SECTION: &str = "[Added Associations]";
const FOLDER_TYPE: &str = "inode/directory";

#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_SWAYBG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)^\s*hl\.exec_cmd\("(swaybg [^"]*)"\)\s*(--[^\n]*)?\n"#).expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_START_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(systemctl --user start )([^"']*)"#).expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_LAUNCHER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"hl\.dsp\.exec_cmd\("[^"]*/\.local/bin/launcher"\)"#).expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_WAYBAR_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[ \t]*hl\.exec_cmd\("waybar[^"]*"\)[ \t]*(--[^\n]*)?\n"#).expect("valid regex")
});
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_TRAILING_COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r",(\s*[}\]])").expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_OSD_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"hl\.dsp\.exec_cmd\("(?:[^"\s]*/)?\.local/bin/osd( [^"]*)"\)"#).expect("valid regex")
});
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_POWER_CMD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"hl\.dsp\.exec_cmd\("(?:[^"\s]*/)?\.local/bin/power-menu"\)"#).expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_SWITCHER_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"hl\.dsp\.exec_cmd\("(?:[^"\s]*/)?\.local/bin/window-switcher( [^"]*)?"\)"#).expect("valid regex")
});
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_OSD_COMMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^(--[^\n]*)~/\.local/bin/osd([^\n]*)\(desktop-osd\.service\)").expect("valid regex")
});
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_PROTO_VIEWER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)(?<=[=;])local\.ImageViewer\.desktop(?=;|$)").expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_THUNAR_CMD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"hl\.dsp\.exec_cmd\("(?:[^"\s]*/)?[Tt]hunar((?: [^"]*)?)"\)"#).expect("valid regex"));
#[allow(clippy::expect_used)] // compile-time validated static regex literals
static RE_BIND_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*hl\.bind\(\s*"([^"]*)""#).expect("valid regex"));

/// Error returned when a migration or rollback refuses to proceed; nothing is changed on refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationError(pub String);

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MigrationError {}

impl From<std::io::Error> for MigrationError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

/// Check whether a `.desktop` entry ID is installed and its `Exec` program is reachable on `PATH`.
#[must_use]
pub fn desktop_entry_installed(app_id: &str) -> bool {
    gio_unix::DesktopAppInfo::new(app_id).is_some()
}

/// Callback running `systemctl --user <args>` and returning its exit status.
pub type Systemctl<'a> = dyn FnMut(&[&str]) -> i32 + 'a;

/// One line-level change to a file with enough surrounding lines to be located uniquely on rollback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// Original lines before the migration.
    pub before: Vec<String>,
    /// Replacement lines written by the migration.
    pub after: Vec<String>,
}

impl Hunk {
    fn to_json(&self) -> JsonValue {
        serde_json::json!({ "before": self.before, "after": self.after })
    }

    fn from_json(value: &JsonValue) -> Option<Self> {
        let obj = value.as_object()?;
        let before =
            obj.get("before")?.as_array()?.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()?;
        let after =
            obj.get("after")?.as_array()?.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()?;
        Some(Self { before, after })
    }
}

fn hunks_to_json(list: &[Hunk]) -> JsonValue {
    JsonValue::Array(list.iter().map(Hunk::to_json).collect())
}

fn hunks_from_json(value: &JsonValue) -> Option<Vec<Hunk>> {
    value.as_array()?.iter().map(Hunk::from_json).collect()
}

/// Verified rollback plan checked in full before modifying any file on disk.
#[derive(Debug, Clone)]
pub struct Undo {
    texts: BTreeMap<PathBuf, String>,
    moves: BTreeMap<PathBuf, PathBuf>,
    duplicates: Vec<PathBuf>,
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let Some(mut sum) = glib::Checksum::new(glib::ChecksumType::Sha256) else {
        return String::new();
    };
    sum.update(bytes);
    sum.string().unwrap_or_default()
}

fn sha256_file(path: &Path) -> Result<String, MigrationError> {
    Ok(sha256_bytes(&fs::read(path)?))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    name.push_str(suffix);
    path.with_file_name(name)
}

fn split_lines_keepends(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split_inclusive('\n').map(str::to_owned).collect()
}

fn find_block(lines: &[String], block: &[String]) -> Vec<usize> {
    if block.is_empty() || block.len() > lines.len() {
        return Vec::new();
    }
    (0..=lines.len() - block.len()).filter(|&i| lines[i..i + block.len()] == *block).collect()
}

/// Compute minimal line-level hunks from `before` to `after` using LCS, widened so each `after` block is unique.
#[must_use]
pub fn hunks(before: &str, after: &str) -> Vec<Hunk> {
    let old = split_lines_keepends(before);
    let new = split_lines_keepends(after);
    let n = old.len();
    let m = new.len();

    // Trim shared prefix & suffix first to keep DP tiny on large files.
    let mut prefix = 0;
    while prefix < n && prefix < m && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < (n - prefix) && suffix < (m - prefix) && old[n - 1 - suffix] == new[m - 1 - suffix] {
        suffix += 1;
    }
    let mid_old = &old[prefix..n - suffix];
    let mid_new = &new[prefix..m - suffix];
    if mid_old.is_empty() && mid_new.is_empty() {
        return Vec::new();
    }

    // Standard LCS table on the differing middle slices.
    let a_len = mid_old.len();
    let b_len = mid_new.len();
    let mut dp = vec![vec![0usize; b_len + 1]; a_len + 1];
    for i in (0..a_len).rev() {
        for j in (0..b_len).rev() {
            dp[i][j] = if mid_old[i] == mid_new[j] { dp[i + 1][j + 1] + 1 } else { dp[i + 1][j].max(dp[i][j + 1]) };
        }
    }

    // Collect non-equal diff spans in original/new coordinates.
    let mut raw_spans: Vec<(usize, usize, usize, usize)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a_len || j < b_len {
        if i < a_len && j < b_len && mid_old[i] == mid_new[j] {
            i += 1;
            j += 1;
        } else {
            let (i1, j1) = (prefix + i, prefix + j);
            while !(i < a_len && j < b_len && mid_old[i] == mid_new[j]) && (i < a_len || j < b_len) {
                if i < a_len && (j == b_len || dp[i + 1][j] >= dp[i][j + 1]) {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            raw_spans.push((i1, prefix + i, j1, prefix + j));
        }
    }

    let mut found = Vec::with_capacity(raw_spans.len());
    for (mut start_a, mut end_a, mut start_b, mut end_b) in raw_spans {
        while end_b == start_b || find_block(&new, &new[start_b..end_b]).len() != 1 {
            if end_b < new.len() && (end_b - start_b).is_multiple_of(2) {
                end_a += 1;
                end_b += 1;
            } else if start_b > 0 {
                start_a -= 1;
                start_b -= 1;
            } else if end_b < new.len() {
                end_a += 1;
                end_b += 1;
            } else {
                break;
            }
        }
        found.push(Hunk { before: old[start_a..end_a].to_vec(), after: new[start_b..end_b].to_vec() });
    }
    found
}

/// Undo recorded `changes` in `text`; returns `MigrationError` if any expected block is missing or ambiguous.
///
/// # Errors
/// Returns `MigrationError` if any hunk is missing, duplicated, or overlaps another hunk.
pub fn revert(text: &str, changes: &[Hunk], name: &str) -> Result<String, MigrationError> {
    let mut lines = split_lines_keepends(text);
    let mut spans: Vec<(usize, usize, &[String])> = Vec::with_capacity(changes.len());
    for change in changes {
        let positions = find_block(&lines, &change.after);
        if positions.len() != 1 {
            let joined = change.after.concat();
            let trimmed = joined.trim();
            let shown = if trimmed.is_empty() { "(the end of the file)" } else { trimmed };
            return Err(MigrationError(format!(
                "{name} no longer has the lines the migration wrote ({shown:?}); nothing was rolled back"
            )));
        }
        let start = positions[0];
        spans.push((start, start + change.after.len(), &change.before));
    }
    spans.sort_by_key(|s| (s.0, s.1));
    for pair in spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(MigrationError(format!(
                "{name} changed around the migration's lines; nothing was rolled back"
            )));
        }
    }
    for (start, end, before) in spans.into_iter().rev() {
        lines.splice(start..end, before.iter().cloned());
    }
    Ok(lines.concat())
}

/// Verify a saved JSON manifest against files on disk before touching anything.
///
/// # Errors
/// Returns `MigrationError` if the record is malformed or any file/backup cannot be cleanly reverted.
pub fn plan_undo(record: &JsonValue, backup_suffix: &str) -> Result<Undo, MigrationError> {
    let Some(obj) = record.as_object() else {
        return Err(MigrationError("the migration record is damaged; nothing was rolled back".to_owned()));
    };
    if obj.contains_key("edited") && !obj.contains_key("changes") {
        return Err(MigrationError(
            "recorded by an older NeoDesk, which could only restore whole files; nothing was rolled back".to_owned(),
        ));
    }
    let changes_val = obj.get("changes");
    let moved_val = obj.get("moved");
    let changes_map = match changes_val {
        None => None,
        Some(v) => Some(
            v.as_object()
                .ok_or_else(|| MigrationError("the migration record is damaged; nothing was rolled back".to_owned()))?,
        ),
    };
    let moved_map = match moved_val {
        None => None,
        Some(v) => Some(
            v.as_object()
                .ok_or_else(|| MigrationError("the migration record is damaged; nothing was rolled back".to_owned()))?,
        ),
    };

    let mut texts = BTreeMap::new();
    if let Some(changes) = changes_map {
        for (name, recorded) in changes {
            let path = PathBuf::from(name);
            if !path.is_file() {
                return Err(MigrationError(format!("{} is gone; nothing was rolled back", path.display())));
            }
            let parsed_hunks = hunks_from_json(recorded)
                .ok_or_else(|| MigrationError("the migration record is damaged; nothing was rolled back".to_owned()))?;
            let current = fs::read_to_string(&path)?;
            let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            texts.insert(path, revert(&current, &parsed_hunks, &fname)?);
        }
    }

    let mut moves = BTreeMap::new();
    let mut duplicates = Vec::new();
    if let Some(moved) = moved_map {
        for (name, digest_val) in moved {
            let Some(digest) = digest_val.as_str() else {
                return Err(MigrationError("the migration record is damaged; nothing was rolled back".to_owned()));
            };
            let path = PathBuf::from(name);
            let backup = with_suffix(&path, backup_suffix);
            if !backup.is_file() || sha256_file(&backup)? != digest {
                return Err(MigrationError(format!(
                    "{} is missing or changed since the migration; nothing was rolled back",
                    backup.display()
                )));
            }
            if path.exists() {
                if !path.is_file() || sha256_file(&path)? != digest {
                    return Err(MigrationError(format!(
                        "{} is back with other content; nothing was rolled back",
                        path.display()
                    )));
                }
                duplicates.push(backup);
            } else {
                moves.insert(backup, path);
            }
        }
    }

    Ok(Undo { texts, moves, duplicates })
}

/// Apply a verified [`Undo`] plan, removing backup files that now match the restored originals.
///
/// # Errors
/// Returns `MigrationError` on filesystem write/rename failure.
pub fn apply_undo(undo: &Undo, backup_suffix: &str) -> Result<Vec<String>, MigrationError> {
    let mut done = Vec::new();
    for (path, text) in &undo.texts {
        fs::write(path, text)?;
        let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let backup = with_suffix(path, backup_suffix);
        if backup.is_file() && fs::read(&backup)? == text.as_bytes() {
            fs::remove_file(&backup)?;
            done.push(format!("restored {fname}"));
        } else {
            let bname = backup.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            done.push(format!("undid the migration's lines in {fname} (later changes kept; {bname} kept)"));
        }
    }
    for (backup, path) in &undo.moves {
        fs::rename(backup, path)?;
        let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        done.push(format!("restored {fname}"));
    }
    for backup in &undo.duplicates {
        fs::remove_file(backup)?;
        let bname = backup.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let orig = bname.strip_suffix(backup_suffix).unwrap_or(&bname);
        done.push(format!("{orig} was already back"));
    }
    Ok(done)
}

fn remove_created(record: &JsonValue) -> Result<Vec<String>, MigrationError> {
    let mut done = Vec::new();
    let Some(created) = record.get("created").and_then(JsonValue::as_object) else {
        return Ok(done);
    };
    for (name, digest_val) in created {
        let Some(digest) = digest_val.as_str() else {
            continue;
        };
        let path = Path::new(name);
        if path.is_file() {
            if sha256_file(path)? == digest {
                fs::remove_file(path)?;
                let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                done.push(format!("removed {fname} (created by the migration)"));
            } else {
                done.push(format!("kept {} (changed since the migration)", path.display()));
            }
        }
    }
    Ok(done)
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            Some('"') | None if c == '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            None if c.is_whitespace() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            Some(_) | None => current.push(c),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn ensure_no_backups(paths: impl Iterator<Item = PathBuf>, backup_suffix: &str) -> Result<(), MigrationError> {
    for path in paths {
        if with_suffix(&path, backup_suffix).exists() {
            let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            return Err(MigrationError(format!(
                "{fname}{backup_suffix} already exists; move it away first so nothing is overwritten"
            )));
        }
    }
    Ok(())
}

type RecordedChanges = (BTreeMap<String, JsonValue>, BTreeMap<String, String>);

fn apply_edits_and_archives(
    edits: Vec<(PathBuf, String)>,
    to_archive: Vec<PathBuf>,
    backup_suffix: &str,
    done: &mut Vec<String>,
) -> Result<RecordedChanges, MigrationError> {
    let mut changes = BTreeMap::new();
    let mut moved_digests = BTreeMap::new();
    for (path, after) in edits {
        let before_bytes = fs::read(&path)?;
        let before_text = String::from_utf8(before_bytes.clone()).map_err(|e| MigrationError(e.to_string()))?;
        let backup = with_suffix(&path, backup_suffix);
        fs::write(&backup, &before_bytes)?;
        changes.insert(path.to_string_lossy().into_owned(), hunks_to_json(&hunks(&before_text, &after)));
        fs::write(&path, &after)?;
        let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let bname = backup.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        done.push(format!("edited {fname} (kept {bname})"));
    }
    for path in to_archive {
        moved_digests.insert(path.to_string_lossy().into_owned(), sha256_file(&path)?);
        fs::rename(&path, with_suffix(&path, backup_suffix))?;
        let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        done.push(format!("archived {fname}"));
    }
    Ok((changes, moved_digests))
}

fn write_manifest(path: &Path, record: &JsonValue) -> Result<(), MigrationError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(record).map_err(|e| MigrationError(e.to_string()))?;
    fs::write(path, body)?;
    Ok(())
}

fn string_list(record: &JsonValue, key: &str) -> Vec<String> {
    record
        .get(key)
        .and_then(JsonValue::as_array)
        .map_or_default(|arr| arr.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect())
}

// ── Core migration (`neodesk migrate [--rollback]`) ─────────────────────────────────────────────────────────────────

/// Rewrite `hyprland.lua` to start NeoDesk's launcher and services instead of legacy prototypes.
#[must_use]
pub fn edit_hyprland(text: &str) -> String {
    let replaced_start = RE_START_LINE
        .replace_all(text, |caps: &fancy_regex::Captures<'_, str>| {
            let prefix = caps.get(1).map_or("", |m| m.as_str());
            let units = caps.get(2).map_or("", |m| m.as_str());
            let mut kept: Vec<&str> = units
                .split_whitespace()
                .filter(|u| !REPLACED_UNITS.contains(u) && !NEODESK_UNITS.contains(u))
                .collect();
            kept.extend_from_slice(NEODESK_UNITS);
            format!("{prefix}{}", kept.join(" "))
        })
        .into_owned();
    let no_swaybg = RE_SWAYBG.replace_all(&replaced_start, "").into_owned();
    RE_LAUNCHER.replace_all(&no_swaybg, NEODESK_LAUNCHER).into_owned()
}

/// Extract `[wallpaper]` key-values equivalent to a `swaybg` launch line in `hyprland.lua`.
#[must_use]
pub fn swaybg_wallpaper(text: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let Ok(Some(caps)) = RE_SWAYBG.captures(text) else {
        return found;
    };
    let Some(cmd) = caps.get(1) else {
        return found;
    };
    let words = split_shell_words(cmd.as_str());
    let mut options: HashMap<&str, &str> = HashMap::new();
    let args = words.get(1..).unwrap_or(&[]);
    for pair in args.chunks(2) {
        if pair.len() == 2 {
            options.insert(pair[0].as_str(), pair[1].as_str());
        }
    }
    if let Some(&img) = options.get("-i").or_else(|| options.get("--image")) {
        found.insert("mode".to_owned(), "image".to_owned());
        found.insert("image".to_owned(), img.to_owned());
    }
    if let Some(&raw) = options.get("-c").or_else(|| options.get("--color")) {
        let stripped = raw.trim_matches('#');
        if !stripped.is_empty() {
            let hex: String = stripped.to_ascii_lowercase().chars().take(6).collect();
            found.insert("colour".to_owned(), format!("#{hex}"));
            found.entry("mode".to_owned()).or_insert_with(|| "colour".to_owned());
        }
    }
    if let Some(&mode) = options.get("-m").or_else(|| options.get("--mode")) {
        let mapped = match mode {
            "fill" | "tile" => Some("fill"),
            "fit" => Some("fit"),
            "center" => Some("centre"),
            "stretch" => Some("stretch"),
            _ => None,
        };
        if let Some(fit) = mapped {
            found.insert("fit".to_owned(), fit.to_owned());
        }
    }
    found
}

/// Filesystem paths used by the core migration.
#[derive(Debug, Clone)]
pub struct Layout {
    /// Home directory.
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    /// NeoDesk state directory (`$XDG_STATE_HOME/neodesk`).
    pub state_dir: PathBuf,
}

impl Layout {
    /// Build from the user's XDG directories.
    #[must_use]
    pub fn of(dirs: &XdgDirs) -> Self {
        Self { home: dirs.home.clone(), config_home: dirs.config_home.clone(), state_dir: dirs.state_dir() }
    }

    fn hyprland_lua(&self) -> PathBuf {
        self.config_home.join("hypr").join("hyprland.lua")
    }

    fn units(&self) -> PathBuf {
        self.config_home.join("systemd").join("user")
    }

    fn scripts(&self) -> PathBuf {
        self.home.join(".local").join("bin")
    }

    fn config_file(&self) -> PathBuf {
        self.config_home.join(APP_NAME).join(CONFIG_FILE_NAME)
    }

    fn manifest(&self) -> PathBuf {
        self.state_dir.join(MANIFEST)
    }
}

/// Core prototype-to-NeoDesk migration (`neodesk migrate [--rollback]`).
pub struct Migration<'a> {
    layout: Layout,
    systemctl: &'a mut Systemctl<'a>,
}

impl<'a> Migration<'a> {
    /// Create a core migration runner.
    pub fn new(layout: Layout, systemctl: &'a mut Systemctl<'a>) -> Self {
        Self { layout, systemctl }
    }

    fn done(&self) -> bool {
        self.layout.manifest().is_file()
    }

    fn wallpaper_config(&self) -> Result<Option<String>, MigrationError> {
        let lua = self.layout.hyprland_lua();
        if !lua.is_file() {
            return Ok(None);
        }
        let found = swaybg_wallpaper(&fs::read_to_string(&lua)?);
        if found.is_empty() {
            return Ok(None);
        }
        let cfg_path = self.layout.config_file();
        let mut settings = if cfg_path.is_file() {
            config::load(&cfg_path).map_err(|e| MigrationError(e.0))?
        } else {
            Config::default()
        };
        for (key, value) in found {
            settings =
                settings.with_value("wallpaper", &key, &ConfigValue::Str(value)).map_err(|e| MigrationError(e.0))?;
        }
        Ok(Some(config::render(&settings)))
    }

    /// Apply the core migration.
    ///
    /// # Errors
    /// Refuses if already migrated, NeoDesk units are missing, or a backup already exists.
    pub fn run(&mut self) -> Result<Vec<String>, MigrationError> {
        let wallpaper = self.wallpaper_config()?;
        let mut edits = Vec::new();
        if let Some(ref wp) = wallpaper
            && self.layout.config_file().is_file()
        {
            edits.push((self.layout.config_file(), wp.clone()));
        }
        let lua = self.layout.hyprland_lua();
        if lua.is_file() {
            let before = fs::read_to_string(&lua)?;
            let after = edit_hyprland(&before);
            if after != before {
                edits.push((lua, after));
            }
        }
        let mut archives = Vec::new();
        for unit in REPLACED_UNITS {
            let p = self.layout.units().join(format!("{unit}.service"));
            if p.is_file() {
                archives.push(p);
            }
        }
        for script in REPLACED_SCRIPTS {
            let p = self.layout.scripts().join(script);
            if p.is_file() {
                archives.push(p);
            }
        }

        if self.done() {
            return Err(MigrationError(format!(
                "already migrated (see {}); use --rollback first",
                self.layout.manifest().display()
            )));
        }
        let missing: Vec<&str> = NEODESK_UNITS
            .iter()
            .copied()
            .filter(|u| (self.systemctl)(&["cat", &format!("{u}.service")]) != 0)
            .collect();
        if !missing.is_empty() {
            return Err(MigrationError(format!(
                "{} not found: install the neodesk package first (nothing was changed)",
                missing.join(", ")
            )));
        }
        ensure_no_backups(edits.iter().map(|(p, _)| p.clone()).chain(archives.iter().cloned()), BACKUP)?;

        let mut done = Vec::new();
        let enabled: Vec<String> = REPLACED_UNITS
            .iter()
            .filter(|u| (self.systemctl)(&["is-enabled", "--quiet", &format!("{u}.service")]) == 0)
            .map(|u| (*u).to_owned())
            .collect();
        let active: Vec<String> = REPLACED_UNITS
            .iter()
            .filter(|u| (self.systemctl)(&["is-active", "--quiet", &format!("{u}.service")]) == 0)
            .map(|u| (*u).to_owned())
            .collect();
        for unit in &active {
            let _ = (self.systemctl)(&["stop", &format!("{unit}.service")]);
            done.push(format!("stopped {unit}"));
        }
        for unit in &enabled {
            let _ = (self.systemctl)(&["disable", &format!("{unit}.service")]);
        }

        let (changes, moved) = apply_edits_and_archives(edits, archives, BACKUP, &mut done)?;
        let mut created = BTreeMap::new();
        if let Some(wp) = wallpaper
            && !self.layout.config_file().is_file()
        {
            let cfg_path = self.layout.config_file();
            if let Some(parent) = cfg_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&cfg_path, &wp)?;
            created.insert(cfg_path.to_string_lossy().into_owned(), sha256_bytes(wp.as_bytes()));
            done.push("carried the wallpaper over from swaybg".to_owned());
        }

        let record = serde_json::json!({
            "changes": changes,
            "moved": moved,
            "created": created,
            "enabled": enabled,
            "active": active,
        });
        write_manifest(&self.layout.manifest(), &record)?;
        let _ = (self.systemctl)(&["daemon-reload"]);
        for unit in NEODESK_UNITS {
            let _ = (self.systemctl)(&["enable", "--now", &format!("{unit}.service")]);
            done.push(format!("started {unit}"));
        }
        Ok(done)
    }

    /// Roll back the core migration.
    ///
    /// # Errors
    /// Refuses if not migrated or if any recorded hunk/backup no longer matches.
    pub fn rollback(&mut self) -> Result<Vec<String>, MigrationError> {
        if !self.done() {
            return Err(MigrationError("nothing to roll back: NeoDesk has not migrated this account".to_owned()));
        }
        let record: JsonValue = serde_json::from_str(&fs::read_to_string(self.layout.manifest())?)
            .map_err(|e| MigrationError(e.to_string()))?;
        let undo = plan_undo(&record, BACKUP)?;
        for unit in NEODESK_UNITS {
            let _ = (self.systemctl)(&["disable", "--now", &format!("{unit}.service")]);
        }
        let mut done = apply_undo(&undo, BACKUP)?;
        done.extend(remove_created(&record)?);
        let _ = (self.systemctl)(&["daemon-reload"]);
        for unit in string_list(&record, "enabled") {
            let _ = (self.systemctl)(&["enable", &format!("{unit}.service")]);
        }
        for unit in string_list(&record, "active") {
            let _ = (self.systemctl)(&["start", &format!("{unit}.service")]);
            done.push(format!("started {unit}"));
        }
        fs::remove_file(self.layout.manifest())?;
        Ok(done)
    }
}

// ── Bar migration (`neodesk migrate --bar [--rollback]`) ────────────────────────────────────────────────────────────

/// Strip JSONC comments and trailing commas without altering string literals.
#[must_use]
pub fn strip_jsonc(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap_or('\0');
        let clen = ch.len_utf8();
        if in_string {
            out.push(ch);
            if ch == '\\' && i + clen < bytes.len() {
                let next = text[i + clen..].chars().next().unwrap_or('\0');
                out.push(next);
                i += clen + next.len_utf8();
                continue;
            }
            if ch == '"' {
                in_string = false;
            }
            i += clen;
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
            i += clen;
        } else if text[i..].starts_with("//") {
            match text[i..].find('\n') {
                Some(nl) => i += nl,
                None => break,
            }
        } else if text[i..].starts_with("/*") {
            match text[i + 2..].find("*/") {
                Some(end) => i += 2 + end + 2,
                None => break,
            }
        } else {
            out.push(ch);
            i += clen;
        }
    }
    RE_TRAILING_COMMA.replace_all(&out, "$1").into_owned()
}

/// Translate Waybar module click commands and workspace-preview options to `[bar]` config values.
#[must_use]
pub fn bar_settings(waybar: &serde_json::Map<String, JsonValue>) -> BTreeMap<String, ConfigValue> {
    let mut found = BTreeMap::new();
    let bar_fields = Config::fields_of("bar").unwrap_or(&[]);
    for &(module, item) in WAYBAR_ITEMS {
        let Some(settings) = waybar.get(module).and_then(JsonValue::as_object) else {
            continue;
        };
        for (click, key) in [("on-click", format!("{item}_click")), ("on-click-right", format!("{item}_right_click"))] {
            let Some(command) = settings.get(click).and_then(JsonValue::as_str) else {
                continue;
            };
            if !bar_fields.iter().any(|f| f.name == key) {
                continue;
            }
            let first = split_shell_words(command).into_iter().next().unwrap_or_default();
            let script = Path::new(&first).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let val = if BUILT_IN_FLYOUTS.contains(&script.as_str()) { String::new() } else { command.to_owned() };
            found.insert(key, ConfigValue::Str(val));
        }
    }
    if let Some(preview) = waybar.get("cffi/workspace-preview").and_then(JsonValue::as_object) {
        for &(option, key) in PREVIEW_KEYS {
            match preview.get(option) {
                Some(JsonValue::String(s)) => {
                    found.insert(key.to_owned(), ConfigValue::Str(s.clone()));
                }
                Some(JsonValue::Number(n)) if n.is_i64() => {
                    if let Some(v) = n.as_i64() {
                        found.insert(key.to_owned(), ConfigValue::Int(v));
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// Filesystem paths used by `--bar` migration.
#[derive(Debug, Clone)]
pub struct BarLayout {
    /// `$XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    /// `$XDG_STATE_HOME/neodesk`.
    pub state_dir: PathBuf,
}

impl BarLayout {
    fn waybar_config(&self) -> PathBuf {
        self.config_home.join("waybar").join("config.jsonc")
    }

    fn hyprland_lua(&self) -> PathBuf {
        self.config_home.join("hypr").join("hyprland.lua")
    }

    fn config_file(&self) -> PathBuf {
        self.config_home.join(APP_NAME).join(CONFIG_FILE_NAME)
    }

    fn manifest(&self) -> PathBuf {
        self.state_dir.join(BAR_MANIFEST)
    }
}

/// Switch between Waybar and NeoDesk's native bar (`neodesk migrate --bar [--rollback]`).
pub struct BarSwitch<'a> {
    layout: BarLayout,
    systemctl: &'a mut Systemctl<'a>,
    waybar_running: &'a mut (dyn FnMut() -> bool + 'a),
    stop_waybar: &'a mut (dyn FnMut() + 'a),
    start_waybar: &'a mut (dyn FnMut() + 'a),
}

impl<'a> BarSwitch<'a> {
    /// Create a bar switch runner.
    pub fn new(
        layout: BarLayout,
        systemctl: &'a mut Systemctl<'a>,
        waybar_running: &'a mut (dyn FnMut() -> bool + 'a),
        stop_waybar: &'a mut (dyn FnMut() + 'a),
        start_waybar: &'a mut (dyn FnMut() + 'a),
    ) -> Self {
        Self { layout, systemctl, waybar_running, stop_waybar, start_waybar }
    }

    fn neodesk_config(&self) -> Result<String, MigrationError> {
        let cfg_path = self.layout.config_file();
        let mut settings = if cfg_path.is_file() {
            config::load(&cfg_path).map_err(|e| MigrationError(e.0))?
        } else {
            Config::default()
        };
        let mut found = BTreeMap::new();
        let wb = self.layout.waybar_config();
        if wb.is_file() {
            let text = strip_jsonc(&fs::read_to_string(&wb)?);
            let parsed: JsonValue = serde_json::from_str(&text).map_err(|err| {
                MigrationError(format!("{} could not be read ({err}); nothing was changed", wb.display()))
            })?;
            if let Some(obj) = parsed.as_object() {
                found = bar_settings(obj);
            }
        }
        found.insert("enabled".to_owned(), ConfigValue::Bool(true));
        for (key, value) in found {
            settings = settings.with_value("bar", &key, &value).map_err(|e| MigrationError(e.0))?;
        }
        Ok(config::render(&settings))
    }

    /// Switch from Waybar to NeoDesk's bar.
    ///
    /// # Errors
    /// Refuses if already switched, `neodesk-bar.service` is missing, or a backup already exists.
    pub fn run(&mut self) -> Result<Vec<String>, MigrationError> {
        if self.layout.manifest().is_file() {
            return Err(MigrationError(format!(
                "the bar has already taken over (see {}); use --bar --rollback first",
                self.layout.manifest().display()
            )));
        }
        if (self.systemctl)(&["cat", &format!("{BAR_UNIT}.service")]) != 0 {
            return Err(MigrationError(format!(
                "{BAR_UNIT}.service not found: install the neodesk package first (nothing was changed)"
            )));
        }
        let mut edits = vec![(self.layout.config_file(), self.neodesk_config()?)];
        let lua = self.layout.hyprland_lua();
        if lua.is_file() {
            let before = fs::read_to_string(&lua)?;
            let after = RE_WAYBAR_START.replace_all(&before, "").into_owned();
            if after != before {
                edits.push((lua, after));
            }
        }
        for (path, _) in &edits {
            if with_suffix(path, BAR_BACKUP).exists() {
                let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                return Err(MigrationError(format!(
                    "{fname}{BAR_BACKUP} already exists; move it away first so nothing is overwritten"
                )));
            }
        }

        let mut done = Vec::new();
        let mut changes = BTreeMap::new();
        let mut created = BTreeMap::new();
        for (path, after) in edits {
            if path.is_file() {
                let before_bytes = fs::read(&path)?;
                let before_text = String::from_utf8(before_bytes.clone()).map_err(|e| MigrationError(e.to_string()))?;
                let backup = with_suffix(&path, BAR_BACKUP);
                fs::write(&backup, &before_bytes)?;
                changes.insert(path.to_string_lossy().into_owned(), hunks_to_json(&hunks(&before_text, &after)));
                fs::write(&path, &after)?;
                let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let bname = backup.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                done.push(format!("edited {fname} (kept {bname})"));
            } else {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, &after)?;
                created.insert(path.to_string_lossy().into_owned(), sha256_bytes(after.as_bytes()));
                let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                done.push(format!("created {fname}"));
            }
        }
        let was_running = (self.waybar_running)();
        let record = serde_json::json!({
            "changes": changes,
            "created": created,
            "waybar_was_running": was_running,
        });
        let manifest = self.layout.manifest();
        if let Some(parent) = manifest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&manifest, serde_json::to_string_pretty(&record).map_err(|e| MigrationError(e.to_string()))?)?;
        if was_running {
            (self.stop_waybar)();
            done.push("stopped Waybar".to_owned());
        }
        let _ = (self.systemctl)(&["enable", "--now", &format!("{BAR_UNIT}.service")]);
        done.push(format!("started {BAR_UNIT}"));
        Ok(done)
    }

    /// Roll back from NeoDesk's bar to Waybar.
    ///
    /// # Errors
    /// Refuses if not switched, if `--desktop` is still active, or if rollback checks fail.
    pub fn rollback(&mut self) -> Result<Vec<String>, MigrationError> {
        if !self.layout.manifest().is_file() {
            return Err(MigrationError("nothing to roll back: NeoDesk's bar has not taken over".to_owned()));
        }
        if self.layout.state_dir.join(DESKTOP_MANIFEST).is_file() {
            return Err(MigrationError(
                "the prototypes are retired and Waybar's menus need them: run --desktop --rollback first".to_owned(),
            ));
        }
        let record: JsonValue = serde_json::from_str(&fs::read_to_string(self.layout.manifest())?)
            .map_err(|e| MigrationError(e.to_string()))?;
        let undo = plan_undo(&record, BAR_BACKUP)?;
        let _ = (self.systemctl)(&["disable", "--now", &format!("{BAR_UNIT}.service")]);
        let mut done = vec![format!("stopped {BAR_UNIT}")];
        done.extend(apply_undo(&undo, BAR_BACKUP)?);
        done.extend(remove_created(&record)?);
        if record.get("waybar_was_running").and_then(JsonValue::as_bool).unwrap_or(false) {
            (self.start_waybar)();
            done.push("started Waybar".to_owned());
        }
        fs::remove_file(self.layout.manifest())?;
        Ok(done)
    }
}

// ── Desktop migration (`neodesk migrate --desktop [--rollback]`) ────────────────────────────────────────────────────

/// Rewrite `hyprland.lua` bindings from prototype OSD/power-menu/window-switcher to NeoDesk.
#[must_use]
pub fn edit_desktop_keys(text: &str) -> String {
    let s1 = RE_OSD_CMD.replace_all(text, r#"hl.dsp.exec_cmd("neodesk osd$1")"#).into_owned();
    let s2 = RE_POWER_CMD.replace_all(&s1, r#"hl.dsp.exec_cmd("neodesk power-menu")"#).into_owned();
    let s3 = RE_SWITCHER_CMD
        .replace_all(&s2, |caps: &fancy_regex::Captures<'_, str>| {
            let tail = caps.get(1).map_or("", |m| m.as_str());
            format!(r#"hl.dsp.exec_cmd("neodesk switcher{tail}")"#)
        })
        .into_owned();
    let s4 = RE_OSD_COMMENT.replace_all(&s3, "${1}neodesk osd${2}(NeoDesk's warm host)").into_owned();
    RE_START_LINE
        .replace_all(&s4, |caps: &fancy_regex::Captures<'_, str>| {
            let prefix = caps.get(1).map_or("", |m| m.as_str());
            let units = caps.get(2).map_or("", |m| m.as_str());
            let kept: Vec<&str> = units.split_whitespace().filter(|u| !PROTOTYPE_UNITS.contains(u)).collect();
            format!("{prefix}{}", kept.join(" "))
        })
        .into_owned()
}

/// Replace `local.ImageViewer.desktop` with `org.neodesk.ImageViewer.desktop` in `mimeapps.list`.
#[must_use]
pub fn edit_image_default(text: &str) -> String {
    RE_PROTO_VIEWER.replace_all(text, NEODESK_VIEWER).into_owned()
}

/// Filesystem paths used by `--desktop` migration.
#[derive(Debug, Clone)]
pub struct DesktopLayout {
    /// Home directory.
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    /// `$XDG_DATA_HOME`.
    pub data_home: PathBuf,
    /// `$XDG_STATE_HOME/neodesk`.
    pub state_dir: PathBuf,
}

impl DesktopLayout {
    /// Build from the user's XDG directories.
    #[must_use]
    pub fn of(dirs: &XdgDirs) -> Self {
        Self {
            home: dirs.home.clone(),
            config_home: dirs.config_home.clone(),
            data_home: dirs.data_home.clone(),
            state_dir: dirs.state_dir(),
        }
    }

    fn hyprland_lua(&self) -> PathBuf {
        self.config_home.join("hypr").join("hyprland.lua")
    }

    fn mimeapps(&self) -> PathBuf {
        self.config_home.join("mimeapps.list")
    }

    fn units(&self) -> PathBuf {
        self.config_home.join("systemd").join("user")
    }

    fn scripts(&self) -> PathBuf {
        self.home.join(".local").join("bin")
    }

    fn viewer_entry(&self) -> PathBuf {
        self.data_home.join("applications").join(PROTOTYPE_VIEWER)
    }

    fn switcher_view(&self) -> (PathBuf, PathBuf) {
        let state_home = self.state_dir.parent().unwrap_or(&self.state_dir);
        (state_home.join("window-switcher").join("view"), self.state_dir.join("switcher-view"))
    }

    fn manifest(&self) -> PathBuf {
        self.state_dir.join(DESKTOP_MANIFEST)
    }

    fn bar_manifest(&self) -> PathBuf {
        self.state_dir.join(BAR_MANIFEST)
    }
}

/// Retire desktop-menus prototypes in favor of NeoDesk (`neodesk migrate --desktop [--rollback]`).
pub struct DesktopSwitch<'a> {
    layout: DesktopLayout,
    systemctl: &'a mut Systemctl<'a>,
    installed: &'a mut (dyn FnMut(&str) -> bool + 'a),
}

impl<'a> DesktopSwitch<'a> {
    /// Create a desktop switch runner.
    pub fn new(
        layout: DesktopLayout,
        systemctl: &'a mut Systemctl<'a>,
        installed: &'a mut (dyn FnMut(&str) -> bool + 'a),
    ) -> Self {
        Self { layout, systemctl, installed }
    }

    /// Apply the desktop migration.
    ///
    /// # Errors
    /// Refuses before `--bar`, if already migrated, if packages are missing, or if backups exist.
    pub fn run(&mut self) -> Result<Vec<String>, MigrationError> {
        let mut edits = Vec::new();
        for (path, edit_fn) in [
            (self.layout.hyprland_lua(), edit_desktop_keys as fn(&str) -> String),
            (self.layout.mimeapps(), edit_image_default as fn(&str) -> String),
        ] {
            if path.is_file() {
                let before = fs::read_to_string(&path)?;
                let after = edit_fn(&before);
                if after != before {
                    edits.push((path, after));
                }
            }
        }
        let mut archives = Vec::new();
        for unit in PROTOTYPE_UNITS {
            let p = self.layout.units().join(format!("{unit}.service"));
            if p.is_file() {
                archives.push(p);
            }
        }
        for script in PROTOTYPE_SCRIPTS {
            let p = self.layout.scripts().join(script);
            if p.is_file() {
                archives.push(p);
            }
        }
        if self.layout.viewer_entry().is_file() {
            archives.push(self.layout.viewer_entry());
        }

        if self.layout.manifest().is_file() {
            return Err(MigrationError(format!(
                "the prototypes are already retired (see {}); use --desktop --rollback first",
                self.layout.manifest().display()
            )));
        }
        if !self.layout.bar_manifest().is_file() {
            return Err(MigrationError(
                "switch the bar first (neodesk migrate --bar): Waybar's menus need desktop-menus (nothing was changed)"
                    .to_owned(),
            ));
        }
        if (self.systemctl)(&["cat", "neodesk-warm.service"]) != 0 || !(self.installed)(NEODESK_VIEWER) {
            return Err(MigrationError(
                "NeoDesk's warm host or image viewer is not installed: install the neodesk package first (nothing was changed)"
                    .to_owned(),
            ));
        }
        ensure_no_backups(edits.iter().map(|(p, _)| p.clone()).chain(archives.iter().cloned()), DESKTOP_BACKUP)?;

        let mut done = Vec::new();
        let active: Vec<String> = PROTOTYPE_UNITS
            .iter()
            .filter(|u| (self.systemctl)(&["is-active", "--quiet", &format!("{u}.service")]) == 0)
            .map(|u| (*u).to_owned())
            .collect();
        let enabled: Vec<String> = PROTOTYPE_UNITS
            .iter()
            .filter(|u| (self.systemctl)(&["is-enabled", "--quiet", &format!("{u}.service")]) == 0)
            .map(|u| (*u).to_owned())
            .collect();
        for unit in &active {
            let _ = (self.systemctl)(&["stop", &format!("{unit}.service")]);
            done.push(format!("stopped {unit}"));
        }
        for unit in &enabled {
            let _ = (self.systemctl)(&["disable", &format!("{unit}.service")]);
        }

        let (changes, moved) = apply_edits_and_archives(edits, archives, DESKTOP_BACKUP, &mut done)?;
        let mut created = BTreeMap::new();
        let (old_view, new_view) = self.layout.switcher_view();
        if old_view.is_file() && !new_view.exists() {
            if let Some(parent) = new_view.parent() {
                fs::create_dir_all(parent)?;
            }
            let data = fs::read(&old_view)?;
            fs::write(&new_view, &data)?;
            created.insert(new_view.to_string_lossy().into_owned(), sha256_bytes(&data));
            done.push("carried the switcher's view over".to_owned());
        }

        let record = serde_json::json!({
            "changes": changes,
            "moved": moved,
            "created": created,
            "enabled": enabled,
            "active": active,
        });
        write_manifest(&self.layout.manifest(), &record)?;
        let _ = (self.systemctl)(&["daemon-reload"]);
        Ok(done)
    }

    /// Roll back the desktop migration.
    ///
    /// # Errors
    /// Refuses if not retired or if rollback verification fails.
    pub fn rollback(&mut self) -> Result<Vec<String>, MigrationError> {
        if !self.layout.manifest().is_file() {
            return Err(MigrationError("nothing to roll back: the prototypes have not been retired".to_owned()));
        }
        let record: JsonValue = serde_json::from_str(&fs::read_to_string(self.layout.manifest())?)
            .map_err(|e| MigrationError(e.to_string()))?;
        let undo = plan_undo(&record, DESKTOP_BACKUP)?;
        let mut done = apply_undo(&undo, DESKTOP_BACKUP)?;
        done.extend(remove_created(&record)?);
        let _ = (self.systemctl)(&["daemon-reload"]);
        for unit in string_list(&record, "enabled") {
            let _ = (self.systemctl)(&["enable", &format!("{unit}.service")]);
        }
        for unit in string_list(&record, "active") {
            let _ = (self.systemctl)(&["start", &format!("{unit}.service")]);
            done.push(format!("started {unit}"));
        }
        fs::remove_file(self.layout.manifest())?;
        Ok(done)
    }
}

// ── File Explorer migration (`neodesk migrate --explorer [--rollback]`) ─────────────────────────────────────────────

fn normalize_key(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_uppercase).collect()
}

fn insert_line(lines: &mut Vec<String>, after: Option<usize>, line: String) {
    match after {
        None => {
            if let Some(last) = lines.last_mut()
                && !last.ends_with('\n')
            {
                last.push('\n');
            }
            lines.push(line);
        }
        Some(idx) => {
            if !lines[idx].ends_with('\n') {
                lines[idx].push('\n');
            }
            lines.insert(idx + 1, line);
        }
    }
}

/// Rewrite Thunar keybindings in `hyprland.lua` to File Explorer and bind `SUPER + E`.
///
/// # Errors
/// Refuses if `SUPER + E` is bound to something else or a Thunar bind passes unsupported flags.
pub fn edit_explorer_keys(text: &str) -> Result<String, MigrationError> {
    let mut lines = split_lines_keepends(text);
    let mut folders_bind: Option<usize> = None;
    let mut last_bind: Option<usize> = None;
    let mut has_explorer_key = false;
    let target_explorer = normalize_key(EXPLORER_KEY);
    let target_folders = normalize_key(FOLDERS_KEY);
    let explorer_needle = format!(r#"exec_cmd("{EXPLORER_COMMAND}"#);

    for (i, slot) in lines.iter_mut().enumerate() {
        let line = slot.clone();
        let Ok(Some(bound)) = RE_BIND_KEY.captures(&line) else {
            continue;
        };
        last_bind = Some(i);
        let key = normalize_key(bound.get(1).map_or("", |m| m.as_str()));
        if key == target_explorer {
            if !line.contains(&explorer_needle) {
                return Err(MigrationError(format!(
                    "{EXPLORER_KEY} is already bound ({}); unbind it first (nothing was changed)",
                    line.trim()
                )));
            }
            has_explorer_key = true;
        }
        if key == target_folders && folders_bind.is_none() {
            folders_bind = Some(i);
        }
        let Ok(Some(m)) = RE_THUNAR_CMD.captures(&line) else {
            continue;
        };
        let Some(full) = m.get(0) else {
            continue;
        };
        let folders: Vec<&str> = m.get(1).map_or("", |g| g.as_str()).split_whitespace().collect();
        if folders.iter().any(|w| w.starts_with('-')) {
            return Err(MigrationError(format!(
                "a key runs Thunar with options File Explorer does not take ({}); nothing was changed",
                line.trim()
            )));
        }
        let command = if folders.is_empty() {
            EXPLORER_COMMAND.to_owned()
        } else {
            format!("{EXPLORER_COMMAND} {}", folders.join(" "))
        };
        *slot = format!(r#"{}hl.dsp.exec_cmd("{command}"){}"#, &line[..full.start()], &line[full.end()..]);
    }
    if !has_explorer_key {
        insert_line(&mut lines, folders_bind.or(last_bind), EXPLORER_BIND.to_owned());
    }
    Ok(lines.concat())
}

fn folder_handlers(value: &str, is_default: bool) -> String {
    let entries: Vec<&str> = value.split(';').filter(|e| !e.is_empty()).collect();
    if !is_default && !entries.iter().any(|e| THUNAR_ENTRIES.contains(e)) {
        return value.to_owned();
    }
    let mut found: Vec<&str> = Vec::new();
    if is_default {
        found.push(EXPLORER_ENTRY);
        for entry in entries {
            if !THUNAR_ENTRIES.contains(&entry) && entry != EXPLORER_ENTRY {
                found.push(entry);
            }
        }
    } else {
        for entry in entries {
            let named = if THUNAR_ENTRIES.contains(&entry) { EXPLORER_ENTRY } else { entry };
            if !found.contains(&named) {
                found.push(named);
            }
        }
    }
    let mut out = found.join(";");
    if value.ends_with(';') {
        out.push(';');
    }
    out
}

/// Set `org.neodesk.FileExplorer.desktop` as the `inode/directory` default in `mimeapps.list`.
#[must_use]
pub fn edit_folder_default(text: &str) -> String {
    let mut lines = split_lines_keepends(text);
    let mut section = String::new();
    let mut defaults_at: Option<usize> = None;
    let mut has_default = false;
    let prefix = format!("{FOLDER_TYPE}=");

    for (i, slot) in lines.iter_mut().enumerate() {
        let stripped = slot.trim();
        if stripped.starts_with('[') {
            stripped.clone_into(&mut section);
            if section == DEFAULT_SECTION && defaults_at.is_none() {
                defaults_at = Some(i);
            }
            continue;
        }
        if (section != DEFAULT_SECTION && section != ADDED_SECTION) || !stripped.starts_with(&prefix) {
            continue;
        }
        let line = slot.clone();
        let content = line.trim_end_matches(['\r', '\n']);
        let ending = &line[content.len()..];
        if let Some((key, value)) = content.split_once('=') {
            let is_default = section == DEFAULT_SECTION;
            has_default = has_default || is_default;
            *slot = format!("{key}={}{ending}", folder_handlers(value, is_default));
        }
    }
    if !has_default {
        let entry = format!("{FOLDER_TYPE}={EXPLORER_ENTRY}\n");
        if let Some(idx) = defaults_at {
            insert_line(&mut lines, Some(idx), entry);
        } else {
            let lead = if lines.is_empty() { "" } else { "\n" };
            insert_line(&mut lines, None, format!("{lead}{DEFAULT_SECTION}\n{entry}"));
        }
    }
    lines.concat()
}

/// Filesystem paths used by `--explorer` migration.
#[derive(Debug, Clone)]
pub struct ExplorerLayout {
    /// `$XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    /// `$XDG_DATA_HOME`.
    pub data_home: PathBuf,
    /// `$XDG_STATE_HOME/neodesk`.
    pub state_dir: PathBuf,
}

impl ExplorerLayout {
    /// Build from the user's XDG directories.
    #[must_use]
    pub fn of(dirs: &XdgDirs) -> Self {
        Self { config_home: dirs.config_home.clone(), data_home: dirs.data_home.clone(), state_dir: dirs.state_dir() }
    }

    fn hyprland_lua(&self) -> PathBuf {
        self.config_home.join("hypr").join("hyprland.lua")
    }

    fn mimeapps(&self) -> PathBuf {
        self.config_home.join("mimeapps.list")
    }

    fn file_manager_service(&self) -> PathBuf {
        self.data_home.join("dbus-1").join("services").join(format!("{FILE_MANAGER_NAME}.service"))
    }

    fn manifest(&self) -> PathBuf {
        self.state_dir.join(EXPLORER_MANIFEST)
    }
}

/// Switch File Explorer into Thunar's place (`neodesk migrate --explorer [--rollback]`).
pub struct ExplorerSwitch<'a> {
    layout: ExplorerLayout,
    systemctl: &'a mut Systemctl<'a>,
    installed: &'a mut (dyn FnMut(&str) -> bool + 'a),
}

impl<'a> ExplorerSwitch<'a> {
    /// Create an explorer switch runner.
    pub fn new(
        layout: ExplorerLayout,
        systemctl: &'a mut Systemctl<'a>,
        installed: &'a mut (dyn FnMut(&str) -> bool + 'a),
    ) -> Self {
        Self { layout, systemctl, installed }
    }

    /// Make File Explorer the default file manager.
    ///
    /// # Errors
    /// Refuses if already migrated, uninstalled, or if conflicting binds/files/backups exist.
    pub fn run(&mut self) -> Result<Vec<String>, MigrationError> {
        if self.layout.manifest().is_file() {
            return Err(MigrationError(format!(
                "File Explorer has already taken over (see {}); use --explorer --rollback first",
                self.layout.manifest().display()
            )));
        }
        let unit = format!("{EXPLORER_UNIT}.service");
        if (self.systemctl)(&["cat", &unit]) != 0 || !(self.installed)(EXPLORER_ENTRY) {
            return Err(MigrationError(
                "File Explorer is not installed (its unit or desktop entry is missing): install the neodesk package first (nothing was changed)"
                    .to_owned(),
            ));
        }

        let mut edits = Vec::new();
        let lua = self.layout.hyprland_lua();
        if lua.is_file() {
            let before = fs::read_to_string(&lua)?;
            let after = edit_explorer_keys(&before)?;
            if after != before {
                edits.push((lua, after));
            }
        }
        let mimeapps = self.layout.mimeapps();
        if mimeapps.is_file() {
            let before = fs::read_to_string(&mimeapps)?;
            let after = edit_folder_default(&before);
            if after != before {
                edits.push((mimeapps.clone(), after));
            }
        }

        let mut new_files = Vec::new();
        if !mimeapps.exists() {
            new_files.push((mimeapps, edit_folder_default("")));
        }
        let service = self.layout.file_manager_service();
        if !service.exists() {
            new_files.push((service, FILE_MANAGER_SERVICE.to_owned()));
        } else if !service.is_file() || fs::read_to_string(&service)? != FILE_MANAGER_SERVICE {
            return Err(MigrationError(format!(
                "{} exists and is not File Explorer's; move it away first (nothing was changed)",
                service.display()
            )));
        }

        ensure_no_backups(edits.iter().map(|(p, _)| p.clone()), EXPLORER_BACKUP)?;

        let enabled = (self.systemctl)(&["is-enabled", "--quiet", &unit]) == 0;
        let active = (self.systemctl)(&["is-active", "--quiet", &unit]) == 0;
        let mut done = Vec::new();
        let (changes, _) = apply_edits_and_archives(edits, Vec::new(), EXPLORER_BACKUP, &mut done)?;
        let mut created = BTreeMap::new();
        for (path, text) in new_files {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, &text)?;
            created.insert(path.to_string_lossy().into_owned(), sha256_bytes(text.as_bytes()));
            let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            done.push(format!("created {fname}"));
        }
        let record = serde_json::json!({
            "changes": changes,
            "created": created,
            "enabled": enabled,
            "active": active,
        });
        write_manifest(&self.layout.manifest(), &record)?;
        let _ = (self.systemctl)(&["daemon-reload"]);
        let _ = (self.systemctl)(&["enable", "--now", &unit]);
        done.push(format!("started {EXPLORER_UNIT}"));
        Ok(done)
    }

    /// Roll back File Explorer takeover.
    ///
    /// # Errors
    /// Refuses if not migrated or if rollback checks fail.
    pub fn rollback(&mut self) -> Result<Vec<String>, MigrationError> {
        if !self.layout.manifest().is_file() {
            return Err(MigrationError("nothing to roll back: File Explorer has not taken over".to_owned()));
        }
        let record: JsonValue = serde_json::from_str(&fs::read_to_string(self.layout.manifest())?)
            .map_err(|e| MigrationError(e.to_string()))?;
        let undo = plan_undo(&record, EXPLORER_BACKUP)?;
        let unit = format!("{EXPLORER_UNIT}.service");
        let mut done = Vec::new();
        if !record.get("active").and_then(JsonValue::as_bool).unwrap_or(false) {
            let _ = (self.systemctl)(&["stop", &unit]);
            done.push(format!("stopped {EXPLORER_UNIT}"));
        }
        if !record.get("enabled").and_then(JsonValue::as_bool).unwrap_or(false) {
            let _ = (self.systemctl)(&["disable", &unit]);
        }
        done.extend(apply_undo(&undo, EXPLORER_BACKUP)?);
        done.extend(remove_created(&record)?);
        let _ = (self.systemctl)(&["daemon-reload"]);
        fs::remove_file(self.layout.manifest())?;
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks_and_revert_roundtrip_even_with_later_edits() {
        let before = "line1\nold-a\nline2\nline3\nold-b\nline4\n";
        let after = "line1\nnew-a\nline2\nline3\nnew-b\nline4\n";
        let recorded = hunks(before, after);
        assert_eq!(recorded.len(), 2);
        assert_eq!(revert(after, &recorded, "test.lua").ok().as_deref(), Some(before));

        // Later unrelated edit stays intact when rolling back.
        let edited_later = "line1\nnew-a\nline2\nuser-added\nline3\nnew-b\nline4\n";
        let expected_after_undo = "line1\nold-a\nline2\nuser-added\nline3\nold-b\nline4\n";
        assert_eq!(revert(edited_later, &recorded, "test.lua").ok().as_deref(), Some(expected_after_undo));
    }

    #[test]
    fn strip_jsonc_preserves_strings_and_removes_comments() {
        let raw = r#"{
            // line comment
            "url": "https://example.com//not-a-comment",
            /* block
               comment */
            "clock": { "on-click": "clock-menu", },
        }"#;
        let parsed: JsonValue = serde_json::from_str(&strip_jsonc(raw)).ok().unwrap_or(JsonValue::Null);
        assert_eq!(parsed["url"], "https://example.com//not-a-comment");
        assert_eq!(parsed["clock"]["on-click"], "clock-menu");
    }

    #[test]
    fn explorer_keys_and_folder_default_handle_replaces_and_conflicts() {
        let lua = "hl.bind(\"SUPER + F\", hl.dsp.exec_cmd(\"thunar\"))  -- Files\n";
        let edited = edit_explorer_keys(lua).ok().unwrap_or_default();
        assert_eq!(
            edited,
            "hl.bind(\"SUPER + F\", hl.dsp.exec_cmd(\"neodesk explorer\"))  -- Files\n\
             hl.bind(\"SUPER + E\", hl.dsp.exec_cmd(\"neodesk explorer\"))  -- File Explorer\n"
        );

        let conflict = "hl.bind(\"SUPER + E\", hl.dsp.exec_cmd(\"foot\"))\n";
        assert!(edit_explorer_keys(conflict).is_err());

        let mime = "[Default Applications]\ninode/directory=thunar.desktop;\n";
        assert_eq!(
            edit_folder_default(mime),
            "[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop;\n"
        );
    }

    #[test]
    fn explorer_switch_runs_and_rolls_back_byte_for_byte() {
        let tmp = tempfile::tempdir().ok();
        let Some(tmp) = tmp else { return };
        let config_home = tmp.path().join("config");
        let data_home = tmp.path().join("data");
        let state_dir = tmp.path().join("state").join("neodesk");
        let hypr = config_home.join("hypr");
        let _ = fs::create_dir_all(&hypr);
        let lua_path = hypr.join("hyprland.lua");
        let orig_lua = "hl.bind(\"SUPER + F\", hl.dsp.exec_cmd(\"thunar\"))\n";
        let _ = fs::write(&lua_path, orig_lua);

        let layout = ExplorerLayout { config_home, data_home, state_dir };
        let mut calls: Vec<String> = Vec::new();
        let mut sc = |args: &[&str]| {
            calls.push(args.join(" "));
            i32::from(args.first() != Some(&"cat"))
        };
        let mut inst = |id: &str| id == EXPLORER_ENTRY;
        let mut sw = ExplorerSwitch::new(layout.clone(), &mut sc, &mut inst);
        assert!(sw.run().is_ok());
        assert!(layout.manifest().is_file());
        assert!(sw.rollback().is_ok());
        assert!(!layout.manifest().exists());
        assert_eq!(fs::read_to_string(&lua_path).ok().as_deref(), Some(orig_lua));
    }

    #[test]
    fn bar_switch_and_desktop_switch_roundtrip_and_enforce_guards() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let config_home = tmp.path().join("config");
        let data_home = tmp.path().join("data");
        let state_dir = tmp.path().join("state").join("neodesk");
        let hypr = config_home.join("hypr");
        let waybar = config_home.join("waybar");
        let units = config_home.join("systemd").join("user");
        let bin = tmp.path().join(".local").join("bin");
        let apps = data_home.join("applications");
        let old_sw = tmp.path().join("state").join("window-switcher");
        for d in [&hypr, &waybar, &units, &bin, &apps, &old_sw] {
            fs::create_dir_all(d).unwrap();
        }

        let lua_path = hypr.join("hyprland.lua");
        let orig_lua = "\
hl.exec_cmd(\"waybar -c ~/.config/waybar/config.jsonc\") -- bar
-- ~/.local/bin/osd volume (desktop-osd.service)
hl.bind(\"XF86AudioRaiseVolume\", hl.dsp.exec_cmd(\"~/.local/bin/osd volume +5\"))
hl.bind(\"SUPER + P\", hl.dsp.exec_cmd(\"~/.local/bin/power-menu\"))
hl.bind(\"ALT + Tab\", hl.dsp.exec_cmd(\"~/.local/bin/window-switcher --next\"))
hl.exec_cmd(\"systemctl --user start desktop-osd desktop-menus keep-me\")
";
        fs::write(&lua_path, orig_lua).unwrap();
        fs::write(
            waybar.join("config.jsonc"),
            r##"{
                // Waybar config with built-in and custom clicks
                "clock": { "on-click": "clock-menu", "on-click-right": "calcurse" },
                "bluetooth": { "on-click": "bt-menu", "on-click-right": "blueman-manager" },
                "cffi/workspace-preview": { "width": 320, "wallpaper": "/tmp/w.png", "background": "#111111" },
            }"##,
        )
        .unwrap();
        let mime_path = config_home.join("mimeapps.list");
        let orig_mime = "[Default Applications]\nimage/png=local.ImageViewer.desktop;\n";
        fs::write(&mime_path, orig_mime).unwrap();
        fs::write(units.join("desktop-osd.service"), "[Unit]\n").unwrap();
        fs::write(bin.join("osd"), "#!/bin/sh\n").unwrap();
        fs::write(apps.join(PROTOTYPE_VIEWER), "[Desktop Entry]\n").unwrap();
        fs::write(old_sw.join("view"), "grid\n").unwrap();

        let bar_layout = BarLayout { config_home: config_home.clone(), state_dir: state_dir.clone() };
        let mut sc_missing = |_: &[&str]| 1;
        let mut wb_running = || true;
        let stopped = std::cell::Cell::new(0usize);
        let started = std::cell::Cell::new(0usize);
        let mut stop_wb = || stopped.set(stopped.get() + 1);
        let mut start_wb = || started.set(started.get() + 1);
        {
            let mut bsw =
                BarSwitch::new(bar_layout.clone(), &mut sc_missing, &mut wb_running, &mut stop_wb, &mut start_wb);
            assert!(bsw.rollback().is_err());
            assert!(bsw.run().is_err());
        }

        let mut sc_ok = |_: &[&str]| 0;
        {
            let mut bsw = BarSwitch::new(bar_layout.clone(), &mut sc_ok, &mut wb_running, &mut stop_wb, &mut start_wb);
            let done = bsw.run().expect("bar switch run");
            assert!(done.iter().any(|l| l.contains("stopped Waybar")));
            assert!(bsw.run().is_err());
        }
        assert_eq!(stopped.get(), 1);

        let desktop_layout = DesktopLayout {
            home: tmp.path().to_path_buf(),
            config_home: config_home.clone(),
            data_home: data_home.clone(),
            state_dir: state_dir.clone(),
        };
        let mut not_installed = |_: &str| false;
        {
            let mut dsw = DesktopSwitch::new(desktop_layout.clone(), &mut sc_ok, &mut not_installed);
            assert!(dsw.rollback().is_err());
            assert!(dsw.run().is_err());
        }
        let mut installed = |id: &str| id == NEODESK_VIEWER;
        {
            let mut dsw = DesktopSwitch::new(desktop_layout.clone(), &mut sc_ok, &mut installed);
            let done = dsw.run().expect("desktop switch run");
            assert!(done.iter().any(|l| l.contains("carried the switcher's view over")));
            assert!(dsw.run().is_err());
        }
        // Bar rollback refuses while desktop is still retired.
        {
            let mut bsw = BarSwitch::new(bar_layout.clone(), &mut sc_ok, &mut wb_running, &mut stop_wb, &mut start_wb);
            assert!(bsw.rollback().is_err());
        }
        {
            let mut dsw = DesktopSwitch::new(desktop_layout.clone(), &mut sc_ok, &mut installed);
            dsw.rollback().expect("desktop rollback");
        }
        {
            let mut bsw = BarSwitch::new(bar_layout.clone(), &mut sc_ok, &mut wb_running, &mut stop_wb, &mut start_wb);
            bsw.rollback().expect("bar rollback");
        }
        assert_eq!(started.get(), 1);
        assert_eq!(fs::read_to_string(&lua_path).unwrap(), orig_lua);
        assert_eq!(fs::read_to_string(&mime_path).unwrap(), orig_mime);
    }

    #[test]
    fn migration_explorer_and_plan_undo_error_paths_are_enforced() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let config_home = tmp.path().join("config");
        let data_home = tmp.path().join("data");
        let state_dir = tmp.path().join("state").join("neodesk");
        let hypr = config_home.join("hypr");
        let units = config_home.join("systemd").join("user");
        let bin = tmp.path().join(".local").join("bin");
        for d in [&hypr, &units, &bin] {
            fs::create_dir_all(d).unwrap();
        }
        let lua_path = hypr.join("hyprland.lua");
        let orig_lua = "\
hl.exec_cmd(\"swaybg -i /tmp/wall.png -m fill\") -- wp
hl.bind(\"SUPER + Space\", hl.dsp.exec_cmd(\"~/.local/bin/launcher\"))
hl.exec_cmd(\"systemctl --user start password-agent keep-me\")
";
        fs::write(&lua_path, orig_lua).unwrap();
        fs::write(units.join("password-agent.service"), "[Unit]\n").unwrap();
        fs::write(bin.join("launcher"), "#!/bin/sh\n").unwrap();

        let layout =
            Layout { home: tmp.path().to_path_buf(), config_home: config_home.clone(), state_dir: state_dir.clone() };
        let mut sc_missing = |_: &[&str]| 1;
        {
            let mut mig = Migration::new(layout.clone(), &mut sc_missing);
            assert!(mig.rollback().is_err());
            assert!(mig.run().is_err());
        }
        let mut sc_ok = |_: &[&str]| 0;
        {
            let mut mig = Migration::new(layout.clone(), &mut sc_ok);
            let done = mig.run().expect("migration run");
            assert!(done.iter().any(|l| l.contains("wallpaper")));
            assert!(mig.run().is_err());
            mig.rollback().expect("migration rollback");
        }
        assert_eq!(fs::read_to_string(&lua_path).unwrap(), orig_lua);

        // Explorer errors: unsupported Thunar flag, Added Associations rewrite, missing desktop entry, wrong dbus service.
        assert!(edit_explorer_keys("hl.bind(\"SUPER + F\", hl.dsp.exec_cmd(\"thunar --daemon\"))\n").is_err());
        let added = "[Added Associations]\ninode/directory=thunar.desktop;other.desktop;\n";
        let edited_added = edit_folder_default(added);
        assert!(edited_added.contains("org.neodesk.FileExplorer.desktop;other.desktop;"));
        assert!(edited_added.contains("[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop\n"));

        let exp_layout = ExplorerLayout { config_home, data_home, state_dir };
        let dbus_svc = exp_layout.file_manager_service();
        fs::create_dir_all(dbus_svc.parent().unwrap()).unwrap();
        fs::write(&dbus_svc, "[D-BUS Service]\nName=other\n").unwrap();
        let mut inst_ok = |id: &str| id == EXPLORER_ENTRY;
        let mut sw = ExplorerSwitch::new(exp_layout.clone(), &mut sc_ok, &mut inst_ok);
        assert!(sw.rollback().is_err());
        assert!(sw.run().is_err());

        // plan_undo & revert failure guards
        assert!(plan_undo(&JsonValue::Null, BACKUP).is_err());
        assert!(plan_undo(&serde_json::json!({ "edited": {} }), BACKUP).is_err());
        assert!(plan_undo(&serde_json::json!({ "changes": 42 }), BACKUP).is_err());
        assert!(revert("abc\n", &[Hunk { before: vec!["x\n".into()], after: vec!["missing\n".into()] }], "f").is_err());
        let overlap = vec![
            Hunk { before: vec!["x\n".into()], after: vec!["a\n".into(), "b\n".into()] },
            Hunk { before: vec!["y\n".into()], after: vec!["b\n".into(), "c\n".into()] },
        ];
        assert!(revert("a\nb\nc\n", &overlap, "f").is_err());
        assert_eq!(MigrationError("oops".to_owned()).to_string(), "oops");
        let io_err = MigrationError::from(std::io::Error::new(std::io::ErrorKind::NotFound, "missing file"));
        assert!(io_err.to_string().contains("missing file"));
        assert!(!desktop_entry_installed("org.neodesk.DefinitelyMissingTestApp.desktop"));
    }

    #[test]
    fn hunks_widening_shell_words_swaybg_jsonc_and_explorer_helpers_cover_edges() {
        // `find_block` empty/oversized & `hunks` identical + duplicate-context widening + pure deletion.
        assert_eq!(find_block(&["a\n".to_owned()], &[]), Vec::<usize>::new());
        assert_eq!(find_block(&["a\n".to_owned()], &["a\n".to_owned(), "b\n".to_owned()]), Vec::<usize>::new());
        assert_eq!(hunks("same\nline\n", "same\nline\n"), Vec::<Hunk>::new());

        // Replacement creates a duplicate line at EOF so widening must expand backward (`start_a -= 1`).
        let dup_before = "dup\nalpha\nold\n";
        let dup_after = "dup\nalpha\ndup\n";
        let dup_hunks = hunks(dup_before, dup_after);
        assert_eq!(revert(dup_after, &dup_hunks, "dup.lua").unwrap(), dup_before);

        // Pure deletion at the beginning forces forward widening (`end_b < new.len()`).
        let del_before = "drop-me\nkeep1\nkeep2\n";
        let del_after = "keep1\nkeep2\n";
        let del_hunks = hunks(del_before, del_after);
        assert_eq!(revert(del_after, &del_hunks, "del.lua").unwrap(), del_before);

        // Pure deletion to empty file hits the `break` guard when no more context exists,
        // and `revert` reports `(the end of the file)` when an empty `after` block cannot match.
        let empty_hunks = hunks("only\n", "");
        assert_eq!(empty_hunks.len(), 1);
        let empty_err = revert("", &empty_hunks, "only.lua").unwrap_err();
        assert!(empty_err.to_string().contains("(the end of the file)"));

        // `split_shell_words` quotes & escapes + `swaybg_wallpaper` modes and colour-only config.
        assert_eq!(
            split_shell_words(r#"swaybg -i '/tmp/my wall.png' -c "a\"b" /tmp/x\ y"#),
            vec!["swaybg", "-i", "/tmp/my wall.png", "-c", r#"a"b"#, "/tmp/x y",]
        );
        assert!(swaybg_wallpaper("hl.bind(\"SUPER + T\", hl.dsp.exec_cmd(\"foot\"))\n").is_empty());

        let color_only = swaybg_wallpaper("hl.exec_cmd(\"swaybg -c #AABBCC -m center\")\n");
        assert_eq!(color_only.get("mode").map(String::as_str), Some("colour"));
        assert_eq!(color_only.get("colour").map(String::as_str), Some("#aabbcc"));
        assert_eq!(color_only.get("fit").map(String::as_str), Some("centre"));

        assert_eq!(
            swaybg_wallpaper("hl.exec_cmd(\"swaybg -i /tmp/a.png -m fit\")\n").get("fit").map(String::as_str),
            Some("fit")
        );
        assert_eq!(
            swaybg_wallpaper("hl.exec_cmd(\"swaybg -i /tmp/a.png -m stretch\")\n").get("fit").map(String::as_str),
            Some("stretch")
        );
        assert_eq!(swaybg_wallpaper("hl.exec_cmd(\"swaybg -i /tmp/a.png -m unknown\")\n").get("fit"), None);

        // `strip_jsonc` escaped quote inside string, EOF `//` without newline, and unterminated `/*`.
        assert_eq!(strip_jsonc(r#"{"k": "a\"//b"} // eof comment"#).trim(), r#"{"k": "a\"//b"}"#);
        assert_eq!(strip_jsonc(r#"{"k": 1} /* unterminated"#).trim(), r#"{"k": 1}"#);

        // `bar_settings` skips missing click keys cleanly.
        let wb_json: JsonValue = serde_json::json!({
            "battery": { "on-click": "battery-menu" }
        });
        let parsed_bar = bar_settings(wb_json.as_object().unwrap());
        assert_eq!(parsed_bar.get("battery_click"), Some(&ConfigValue::Str(String::new())));

        // `edit_explorer_keys`: already-bound `SUPER + E`, Thunar with folder arg, non-Thunar bind, no trailing `\n`.
        let already = "hl.bind(\"SUPER + E\", hl.dsp.exec_cmd(\"neodesk explorer\"))\n\
                       hl.bind(\"SUPER + T\", hl.dsp.exec_cmd(\"foot\"))\n\
                       hl.bind(\"SUPER + F\", hl.dsp.exec_cmd(\"thunar ~/Downloads\"))";
        let edited = edit_explorer_keys(already).expect("edit explorer keys");
        assert!(edited.contains(r#"hl.dsp.exec_cmd("neodesk explorer ~/Downloads")"#));
        assert_eq!(edited.matches("SUPER + E").count(), 1);

        // `insert_line` appends newline when inserting after a non-newline-terminated line and at EOF.
        let no_nl_bind = "hl.bind(\"SUPER + T\", hl.dsp.exec_cmd(\"foot\"))";
        let with_e = edit_explorer_keys(no_nl_bind).expect("insert after bind without newline");
        assert!(with_e.contains("foot\"))\nhl.bind(\"SUPER + E\""));
        let no_binds = "-- comment without newline";
        let with_e_eof = edit_explorer_keys(no_binds).expect("insert at eof without newline");
        assert!(with_e_eof.starts_with("-- comment without newline\nhl.bind(\"SUPER + E\""));

        // `edit_folder_default`: non-Thunar `[Added Associations]` unchanged, extra default handler preserved,
        // existing `[Default Applications]` section without `inode/directory=` inserts inside that section.
        let untouched_added = "[Added Associations]\ninode/directory=dolphin.desktop;\n";
        let res_added = edit_folder_default(untouched_added);
        assert!(res_added.contains("[Added Associations]\ninode/directory=dolphin.desktop;\n"));

        let multi_default =
            "[Default Applications]\ntext/plain=gedit.desktop\ninode/directory=thunar.desktop;dolphin.desktop;\n";
        let res_multi = edit_folder_default(multi_default);
        assert!(res_multi.contains("inode/directory=org.neodesk.FileExplorer.desktop;dolphin.desktop;\n"));
        assert!(res_multi.contains("text/plain=gedit.desktop\n"));

        let empty_defaults = "[Default Applications]\ntext/plain=gedit.desktop\n";
        let res_insert = edit_folder_default(empty_defaults);
        assert!(res_insert.starts_with("[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop\n"));
    }

    #[test]
    fn plan_undo_apply_undo_remove_created_and_layouts_cover_edge_branches() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            state_home: tmp.path().join("state"),
            cache_home: tmp.path().join("cache"),
            runtime_dir: None,
        };
        assert_eq!(Layout::of(&dirs).state_dir, dirs.state_dir());
        assert_eq!(DesktopLayout::of(&dirs).data_home, dirs.data_home);
        assert_eq!(ExplorerLayout::of(&dirs).config_home, dirs.config_home);

        // `plan_undo` with omitted `changes`, missing edited file, damaged `moved`, missing backup, conflicting content.
        let empty_undo = plan_undo(&serde_json::json!({}), BACKUP).expect("empty undo");
        assert_eq!(apply_undo(&empty_undo, BACKUP).expect("apply empty"), Vec::<String>::new());

        let missing_file = tmp.path().join("gone.lua");
        assert!(
            plan_undo(&serde_json::json!({ "changes": { missing_file.to_string_lossy().as_ref(): [] } }), BACKUP)
                .is_err()
        );
        assert!(plan_undo(&serde_json::json!({ "moved": { "/tmp/x": 123 } }), BACKUP).is_err());

        let moved_orig = tmp.path().join("script");
        let moved_bak = with_suffix(&moved_orig, BACKUP);
        // Missing backup fails.
        assert!(
            plan_undo(&serde_json::json!({ "moved": { moved_orig.to_string_lossy().as_ref(): "deadbeef" } }), BACKUP)
                .is_err()
        );

        // Backup exists, original is back with DIFFERENT content -> fails.
        fs::write(&moved_bak, "original\n").unwrap();
        let digest = sha256_file(&moved_bak).unwrap();
        fs::write(&moved_orig, "different\n").unwrap();
        assert!(
            plan_undo(&serde_json::json!({ "moved": { moved_orig.to_string_lossy().as_ref(): digest } }), BACKUP)
                .is_err()
        );

        // Backup exists, original is back with IDENTICAL content -> treated as duplicate and removed cleanly.
        fs::write(&moved_orig, "original\n").unwrap();
        let dup_undo =
            plan_undo(&serde_json::json!({ "moved": { moved_orig.to_string_lossy().as_ref(): digest } }), BACKUP)
                .expect("duplicate undo");
        let dup_done = apply_undo(&dup_undo, BACKUP).expect("apply duplicate");
        assert!(dup_done.iter().any(|m| m.contains("was already back")));
        assert!(!moved_bak.exists());

        // `apply_undo` keeps backup when later user edits remain after reverting migration lines.
        let edited = tmp.path().join("edited.lua");
        let edited_bak = with_suffix(&edited, BACKUP);
        fs::write(&edited_bak, "a\nold\nb\n").unwrap();
        fs::write(&edited, "a\nnew\nb\nuser-added\n").unwrap();
        let rec = serde_json::json!({
            "changes": { edited.to_string_lossy().as_ref(): hunks_to_json(&hunks("a\nold\nb\n", "a\nnew\nb\n")) }
        });
        let keep_undo = plan_undo(&rec, BACKUP).expect("plan keep undo");
        let keep_done = apply_undo(&keep_undo, BACKUP).expect("apply keep undo");
        assert!(keep_done.iter().any(|m| m.contains("later changes kept")));
        assert!(edited_bak.is_file());
        assert_eq!(fs::read_to_string(&edited).unwrap(), "a\nold\nb\nuser-added\n");

        // `remove_created`: absent `created`, non-string entry, and modified created file kept.
        assert_eq!(remove_created(&serde_json::json!({})).unwrap(), Vec::<String>::new());
        let created_file = tmp.path().join("created.toml");
        fs::write(&created_file, "changed-by-user\n").unwrap();
        let created_done = remove_created(&serde_json::json!({
            "created": {
                "ignored-bad": 42,
                created_file.to_string_lossy().as_ref(): sha256_bytes(b"original\n"),
            }
        }))
        .unwrap();
        assert!(created_done.iter().any(|m| m.contains("changed since the migration")));
        assert!(created_file.is_file());
    }

    #[test]
    fn switches_handle_existing_configs_backups_invalid_waybar_and_prereq_guards() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let config_home = tmp.path().join("config");
        let data_home = tmp.path().join("data");
        let state_dir = tmp.path().join("state").join("neodesk");
        let hypr = config_home.join("hypr");
        let waybar = config_home.join("waybar");
        let neodesk_cfg_dir = config_home.join(APP_NAME);
        for d in [&hypr, &waybar, &neodesk_cfg_dir] {
            fs::create_dir_all(d).unwrap();
        }
        let cfg_file = neodesk_cfg_dir.join(CONFIG_FILE_NAME);
        fs::write(&cfg_file, config::render(&Config::default())).unwrap();

        let mut sc_ok = |_: &[&str]| 0;

        // Core `Migration` without `hyprland.lua` succeeds (wallpaper_config returns None), then with existing
        // `config.toml` + `swaybg` edits `config.toml` in place and refuses pre-existing `.before-neodesk` backup.
        let core_layout =
            Layout { home: tmp.path().to_path_buf(), config_home: config_home.clone(), state_dir: state_dir.clone() };
        {
            let mut mig = Migration::new(core_layout.clone(), &mut sc_ok);
            mig.run().expect("run without lua");
            mig.rollback().expect("rollback without lua");
        }
        let lua_path = hypr.join("hyprland.lua");
        fs::write(&lua_path, "-- hyprland config\nhl.exec_cmd(\"swaybg -i /tmp/w.png -m fill\")\n").unwrap();
        let backup_cfg = with_suffix(&cfg_file, BACKUP);
        fs::write(&backup_cfg, "stale").unwrap();
        {
            let mut mig = Migration::new(core_layout.clone(), &mut sc_ok);
            assert!(mig.run().is_err());
        }
        fs::remove_file(&backup_cfg).unwrap();
        {
            let mut mig = Migration::new(core_layout.clone(), &mut sc_ok);
            let done = mig.run().expect("run editing existing config.toml");
            assert!(done.iter().any(|l| l.contains("edited config.toml")));
            mig.rollback().expect("rollback existing config.toml");
        }

        // `DesktopSwitch` refuses before `--bar` is run.
        let desktop_layout = DesktopLayout {
            home: tmp.path().to_path_buf(),
            config_home: config_home.clone(),
            data_home: data_home.clone(),
            state_dir: state_dir.clone(),
        };
        let mut inst_all = |_: &str| true;
        {
            let mut dsw = DesktopSwitch::new(desktop_layout, &mut sc_ok, &mut inst_all);
            let err = dsw.run().unwrap_err();
            assert!(err.to_string().contains("switch the bar first"));
        }

        // `BarSwitch` rejects invalid Waybar JSON and pre-existing `.before-neodesk-bar` backups, then edits existing
        // `config.toml` cleanly.
        let bar_layout = BarLayout { config_home: config_home.clone(), state_dir: state_dir.clone() };
        fs::write(waybar.join("config.jsonc"), "{ invalid json").unwrap();
        let mut wb_running = || false;
        let mut noop = || {};
        let mut noop2 = || {};
        {
            let mut bsw = BarSwitch::new(bar_layout.clone(), &mut sc_ok, &mut wb_running, &mut noop, &mut noop2);
            assert!(bsw.run().is_err());
        }
        fs::remove_file(waybar.join("config.jsonc")).unwrap();
        let bar_bak = with_suffix(&cfg_file, BAR_BACKUP);
        fs::write(&bar_bak, "stale").unwrap();
        {
            let mut bsw = BarSwitch::new(bar_layout.clone(), &mut sc_ok, &mut wb_running, &mut noop, &mut noop2);
            assert!(bsw.run().is_err());
        }
        fs::remove_file(&bar_bak).unwrap();
        {
            let mut bsw = BarSwitch::new(bar_layout, &mut sc_ok, &mut wb_running, &mut noop, &mut noop2);
            let done = bsw.run().expect("bar switch edits existing config.toml");
            assert!(done.iter().any(|l| l.contains("edited config.toml")));
            bsw.rollback().expect("bar rollback");
        }

        // `ExplorerSwitch`: refuses when desktop entry missing, edits existing `mimeapps.list`, refuses double-run.
        let exp_layout = ExplorerLayout { config_home: config_home.clone(), data_home, state_dir };
        let mime_path = config_home.join("mimeapps.list");
        fs::write(&mime_path, "[Default Applications]\ninode/directory=thunar.desktop;\n").unwrap();
        let mut inst_none = |_: &str| false;
        {
            let mut esw = ExplorerSwitch::new(exp_layout.clone(), &mut sc_ok, &mut inst_none);
            assert!(esw.run().is_err());
        }
        let mut inst_exp = |id: &str| id == EXPLORER_ENTRY;
        {
            let mut esw = ExplorerSwitch::new(exp_layout, &mut sc_ok, &mut inst_exp);
            let done = esw.run().expect("explorer switch edits existing mimeapps");
            assert!(done.iter().any(|l| l.contains("edited mimeapps.list")));
            assert!(esw.run().is_err());
            esw.rollback().expect("explorer rollback");
        }
    }
}
