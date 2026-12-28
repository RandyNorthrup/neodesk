// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Owner-only `0600` SQLite persistence, smart folders, checklists, and search for NeoDesk Notes.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};

/// Owner-only permissions applied to the SQLite notes database.
pub const DB_FILE_MODE: u32 = 0o600;
/// Database filename under `$XDG_DATA_HOME/neodesk/`.
pub const DB_FILENAME: &str = "notes.db";
/// Days before soft-deleted notes are eligible for automatic purge (matching Apple Notes).
pub const TRASH_RETENTION_DAYS: i64 = 30;
const SECONDS_PER_DAY: i64 = 86_400;
const SNIPPET_MAX_CHARS: usize = 96;

/// Unchecked checklist prefix inserted into note lines.
pub const CHECKBOX_UNCHECKED: &str = "☐ ";
/// Checked checklist prefix inserted into note lines.
pub const CHECKBOX_CHECKED: &str = "☑ ";

/// Sidebar folder filter selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderFilter {
    /// Every non-deleted note across all folders.
    All,
    /// Only pinned non-deleted notes.
    Pinned,
    /// Soft-deleted notes awaiting restore or permanent deletion.
    RecentlyDeleted,
    /// Non-deleted notes belonging to a specific user folder.
    Custom(i64),
}

/// A user-created folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// SQLite row id.
    pub id: i64,
    /// Folder display name.
    pub name: String,
    /// Number of active (non-deleted) notes inside this folder.
    pub note_count: usize,
}

/// Summary counts for the three built-in smart folders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SmartCounts {
    /// All active notes.
    pub all: usize,
    /// Pinned active notes.
    pub pinned: usize,
    /// Notes in Recently Deleted.
    pub deleted: usize,
}

/// A single note stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// SQLite row id.
    pub id: i64,
    /// Optional owning user folder id (`None` = top-level "Notes").
    pub folder_id: Option<i64>,
    /// Derived display title (first non-empty line, or `"New Note"`).
    pub title: String,
    /// Full note text content.
    pub body: String,
    /// Whether the note is pinned to the top of its list.
    pub pinned: bool,
    /// Soft-deletion timestamp in UNIX seconds (`None` = active).
    pub deleted_at: Option<i64>,
    /// Creation timestamp in UNIX seconds.
    pub created_at: i64,
    /// Last modification timestamp in UNIX seconds.
    pub updated_at: i64,
}

impl Note {
    /// Second-line preview snippet for the middle notes list.
    #[must_use]
    pub fn snippet(&self) -> String {
        derive_snippet(&self.body)
    }
}

/// Derive an Apple Notes-style title from the first non-empty line of `body`.
#[must_use]
pub fn derive_title(body: &str) -> String {
    for raw in body.lines() {
        let trimmed = raw
            .trim()
            .trim_start_matches('#')
            .trim_start_matches(CHECKBOX_UNCHECKED)
            .trim_start_matches(CHECKBOX_CHECKED)
            .trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(80).collect();
        }
    }
    "New Note".to_owned()
}

/// Derive a clean single-line snippet from lines after the title line.
#[must_use]
pub fn derive_snippet(body: &str) -> String {
    let mut skipped_title = false;
    let mut parts = Vec::new();
    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !skipped_title {
            skipped_title = true;
            continue;
        }
        parts.push(trimmed);
        if parts.iter().map(|s| s.len()).sum::<usize>() >= SNIPPET_MAX_CHARS {
            break;
        }
    }
    if parts.is_empty() {
        return "No additional text".to_owned();
    }
    let joined = parts.join(" ");
    if joined.chars().count() > SNIPPET_MAX_CHARS {
        let truncated: String = joined.chars().take(SNIPPET_MAX_CHARS).collect();
        format!("{truncated}…")
    } else {
        joined
    }
}

/// Toggle or insert a checklist marker on a single line (`plain` → `☐ plain` → `☑ plain` → `☐ plain`).
#[must_use]
pub fn toggle_checklist_line(line: &str) -> String {
    let indent_len = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(indent_len);
    if let Some(after) = rest.strip_prefix(CHECKBOX_UNCHECKED) {
        format!("{indent}{CHECKBOX_CHECKED}{after}")
    } else if let Some(after) = rest.strip_prefix(CHECKBOX_CHECKED) {
        format!("{indent}{CHECKBOX_UNCHECKED}{after}")
    } else if let Some(after) = rest.strip_prefix("- [ ] ") {
        format!("{indent}{CHECKBOX_CHECKED}{after}")
    } else if let Some(after) = rest.strip_prefix("- [x] ").or_else(|| rest.strip_prefix("- [X] ")) {
        format!("{indent}{CHECKBOX_UNCHECKED}{after}")
    } else {
        format!("{indent}{CHECKBOX_UNCHECKED}{rest}")
    }
}

/// Export a note to portable GitHub-Flavored Markdown (converting `☐`/`☑` to `- [ ]`/`- [x]`).
#[must_use]
pub fn export_markdown(note: &Note) -> String {
    let mut out = String::new();
    for line in note.body.lines() {
        let indent_len = line.len() - line.trim_start().len();
        let (indent, rest) = line.split_at(indent_len);
        if let Some(after) = rest.strip_prefix(CHECKBOX_UNCHECKED) {
            out.push_str(indent);
            out.push_str("- [ ] ");
            out.push_str(after);
        } else if let Some(after) = rest.strip_prefix(CHECKBOX_CHECKED) {
            out.push_str(indent);
            out.push_str("- [x] ");
            out.push_str(after);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Count words and characters in `body` for the editor footer.
#[must_use]
pub fn stats(body: &str) -> (usize, usize) {
    (body.split_whitespace().count(), body.chars().count())
}

/// Read the desktop 12-hour vs 24-hour clock preference (`org.gnome.desktop.interface` `clock-format`).
#[must_use]
pub fn desktop_uses_24h() -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    if source.lookup("org.gnome.desktop.interface", true).is_none() {
        return false;
    }
    let settings = gio::Settings::new("org.gnome.desktop.interface");
    gio::prelude::SettingsExt::string(&settings, "clock-format") == "24h"
}

/// Format a UNIX timestamp with explicit `now` and `clock_24h` mode (`%-I:%M %p` vs `%H:%M`).
#[must_use]
pub fn format_timestamp_with(epoch_secs: i64, now: i64, clock_24h: bool) -> String {
    let age = now.saturating_sub(epoch_secs);
    let Ok(dt) = glib::DateTime::from_unix_local(epoch_secs) else {
        return String::new();
    };
    if age < SECONDS_PER_DAY {
        let fmt = if clock_24h { "%H:%M" } else { "%-I:%M %p" };
        dt.format(fmt).map_or_else(|_| String::new(), |s| s.to_string())
    } else if age < SECONDS_PER_DAY * 7 {
        let fmt = if clock_24h { "%a %H:%M" } else { "%a %-I:%M %p" };
        dt.format(fmt).map_or_else(|_| String::new(), |s| s.to_string())
    } else {
        dt.format("%b %e, %Y").map_or_else(|_| String::new(), |s| s.to_string())
    }
}

/// Format a UNIX timestamp into a concise local display string respecting desktop 12h/24h clock format.
#[must_use]
pub fn format_timestamp(epoch_secs: i64) -> String {
    format_timestamp_with(epoch_secs, unix_now(), desktop_uses_24h())
}

/// Current UNIX timestamp in seconds.
#[must_use]
pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Persistent SQLite store backing NeoDesk Notes.
pub struct NoteStore {
    conn: Connection,
}

impl NoteStore {
    /// Open or create the notes database at `path`, enforcing `0600` permissions on disk.
    ///
    /// # Errors
    /// Returns an error if the parent directory cannot be created, permissions fail, or SQLite cannot initialize.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create notes dir: {err}"))?;
        }
        let conn = Connection::open(path).map_err(|err| format!("open notes db: {err}"))?;
        enforce_permissions(path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS folders (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 name TEXT NOT NULL UNIQUE COLLATE NOCASE,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS notes (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 folder_id INTEGER REFERENCES folders(id) ON DELETE SET NULL,
                 title TEXT NOT NULL,
                 body TEXT NOT NULL,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 deleted_at INTEGER,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_notes_updated ON notes(deleted_at, pinned DESC, updated_at DESC);",
        )
        .map_err(|err| format!("init notes schema: {err}"))?;
        let store = Self { conn };
        let _ = store.purge_expired_trash(unix_now());
        Ok(store)
    }

    /// Permanently delete soft-deleted notes older than [`TRASH_RETENTION_DAYS`].
    ///
    /// # Errors
    /// SQLite delete failed.
    pub fn purge_expired_trash(&self, now: i64) -> Result<usize, String> {
        let cutoff = now.saturating_sub(TRASH_RETENTION_DAYS * SECONDS_PER_DAY);
        self.conn
            .execute("DELETE FROM notes WHERE deleted_at IS NOT NULL AND deleted_at <= ?1", params![cutoff])
            .map_err(|err| format!("purge trash: {err}"))
    }

    /// Smart-folder badge counts (`All`, `Pinned`, `Recently Deleted`).
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn smart_counts(&self) -> Result<SmartCounts, String> {
        let all: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM notes WHERE deleted_at IS NULL", [], |r| r.get(0))
            .map_err(|err| format!("count all: {err}"))?;
        let pinned: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM notes WHERE deleted_at IS NULL AND pinned = 1", [], |r| r.get(0))
            .map_err(|err| format!("count pinned: {err}"))?;
        let deleted: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM notes WHERE deleted_at IS NOT NULL", [], |r| r.get(0))
            .map_err(|err| format!("count deleted: {err}"))?;
        Ok(SmartCounts {
            all: usize::try_from(all).unwrap_or(0),
            pinned: usize::try_from(pinned).unwrap_or(0),
            deleted: usize::try_from(deleted).unwrap_or(0),
        })
    }

    /// List all user folders sorted alphabetically with active note counts.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn list_folders(&self) -> Result<Vec<Folder>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT f.id, f.name, COUNT(n.id)
                 FROM folders f
                 LEFT JOIN notes n ON n.folder_id = f.id AND n.deleted_at IS NULL
                 GROUP BY f.id, f.name
                 ORDER BY f.name COLLATE NOCASE ASC",
            )
            .map_err(|err| format!("prepare folders: {err}"))?;
        let rows = stmt
            .query_map([], |r| {
                let count: i64 = r.get(2)?;
                Ok(Folder { id: r.get(0)?, name: r.get(1)?, note_count: usize::try_from(count).unwrap_or(0) })
            })
            .map_err(|err| format!("query folders: {err}"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|err| format!("read folder: {err}"))
    }

    /// Create a new custom folder; rejects blank or duplicate names.
    ///
    /// # Errors
    /// Empty name, duplicate name, or SQLite insert failure.
    pub fn create_folder(&self, raw_name: &str) -> Result<Folder, String> {
        let name = raw_name.trim();
        if name.is_empty() {
            return Err("Folder name cannot be empty".to_owned());
        }
        self.conn
            .execute("INSERT INTO folders (name, created_at) VALUES (?1, ?2)", params![name, unix_now()])
            .map_err(|err| format!("create folder: {err}"))?;
        Ok(Folder { id: self.conn.last_insert_rowid(), name: name.to_owned(), note_count: 0 })
    }

    /// Delete a folder (its notes stay in All Notes with `folder_id = NULL`).
    ///
    /// # Errors
    /// SQLite delete failed.
    pub fn delete_folder(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM folders WHERE id = ?1", params![id])
            .map_err(|err| format!("delete folder: {err}"))?;
        Ok(())
    }

    /// Create a new note inside `folder_id` with initial `body`.
    ///
    /// # Errors
    /// SQLite insert failed.
    pub fn create_note(&self, folder_id: Option<i64>, body: &str) -> Result<Note, String> {
        let now = unix_now();
        let title = derive_title(body);
        self.conn
            .execute(
                "INSERT INTO notes (folder_id, title, body, pinned, deleted_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 0, NULL, ?4, ?4)",
                params![folder_id, title, body, now],
            )
            .map_err(|err| format!("create note: {err}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(Note {
            id,
            folder_id,
            title,
            body: body.to_owned(),
            pinned: false,
            deleted_at: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Fetch one note by id.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn get_note(&self, id: i64) -> Result<Option<Note>, String> {
        self.conn
            .query_row(
                "SELECT id, folder_id, title, body, pinned, deleted_at, created_at, updated_at
                 FROM notes WHERE id = ?1",
                params![id],
                row_to_note,
            )
            .optional()
            .map_err(|err| format!("get note: {err}"))
    }

    /// List notes matching `filter` and optional case-insensitive `search` query, pinned first then newest first.
    ///
    /// # Errors
    /// SQLite query failed.
    pub fn list_notes(&self, filter: FolderFilter, search: &str) -> Result<Vec<Note>, String> {
        let query = search.trim();
        let like = format!("%{}%", escape_like(query));
        let (where_clause, folder_param): (&str, Option<i64>) = match filter {
            FolderFilter::All => ("deleted_at IS NULL", None),
            FolderFilter::Pinned => ("deleted_at IS NULL AND pinned = 1", None),
            FolderFilter::RecentlyDeleted => ("deleted_at IS NOT NULL", None),
            FolderFilter::Custom(fid) => ("deleted_at IS NULL AND folder_id = ?2", Some(fid)),
        };
        let search_clause =
            if query.is_empty() { "" } else { " AND (title LIKE ?1 ESCAPE '\\' OR body LIKE ?1 ESCAPE '\\')" };
        let sql = format!(
            "SELECT id, folder_id, title, body, pinned, deleted_at, created_at, updated_at
             FROM notes
             WHERE {where_clause}{search_clause}
             ORDER BY pinned DESC, updated_at DESC, id DESC"
        );
        let mut stmt = self.conn.prepare(&sql).map_err(|err| format!("prepare list notes: {err}"))?;
        let mapped = match (query.is_empty(), folder_param) {
            (true, None) => stmt.query_map([], row_to_note),
            (true, Some(fid)) => stmt.query_map(params![like, fid], row_to_note),
            (false, None) => stmt.query_map(params![like], row_to_note),
            (false, Some(fid)) => stmt.query_map(params![like, fid], row_to_note),
        }
        .map_err(|err| format!("query notes: {err}"))?;
        mapped.collect::<Result<Vec<_>, _>>().map_err(|err| format!("read note: {err}"))
    }

    /// Persist edited `body` for `id`, updating its derived title and `updated_at` timestamp.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn update_body(&self, id: i64, body: &str) -> Result<Note, String> {
        let now = unix_now();
        let title = derive_title(body);
        self.conn
            .execute(
                "UPDATE notes SET title = ?1, body = ?2, updated_at = ?3 WHERE id = ?4",
                params![title, body, now, id],
            )
            .map_err(|err| format!("update note: {err}"))?;
        self.get_note(id)?.ok_or_else(|| format!("note {id} not found"))
    }

    /// Set or clear the pinned state of a note.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<(), String> {
        self.conn
            .execute("UPDATE notes SET pinned = ?1 WHERE id = ?2", params![i64::from(pinned), id])
            .map_err(|err| format!("set pinned: {err}"))?;
        Ok(())
    }

    /// Move a note into Recently Deleted (unpinning it so Pinned counts stay accurate).
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn soft_delete_note(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE notes SET deleted_at = ?1, pinned = 0 WHERE id = ?2", params![unix_now(), id])
            .map_err(|err| format!("soft delete note: {err}"))?;
        Ok(())
    }

    /// Restore a note from Recently Deleted back to active notes.
    ///
    /// # Errors
    /// SQLite update failed.
    pub fn restore_note(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE notes SET deleted_at = NULL, updated_at = ?1 WHERE id = ?2", params![unix_now(), id])
            .map_err(|err| format!("restore note: {err}"))?;
        Ok(())
    }

    /// Permanently delete a note from SQLite.
    ///
    /// # Errors
    /// SQLite delete failed.
    pub fn delete_permanently(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM notes WHERE id = ?1", params![id])
            .map_err(|err| format!("delete note: {err}"))?;
        Ok(())
    }
}

fn row_to_note(r: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    let pinned_int: i64 = r.get(4)?;
    Ok(Note {
        id: r.get(0)?,
        folder_id: r.get(1)?,
        title: r.get(2)?,
        body: r.get(3)?,
        pinned: pinned_int != 0,
        deleted_at: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn enforce_permissions(path: &Path) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(DB_FILE_MODE))
        .map_err(|err| format!("chmod 0600 {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_enforces_0600_and_supports_folders_pin_search_and_trash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join(DB_FILENAME);
        let store = NoteStore::open(&db).expect("open store");
        let mode = fs::metadata(&db).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "notes.db must be 0600");

        let work = store.create_folder("Work").expect("create folder");
        let n1 = store.create_note(Some(work.id), "# Release Plan\n☐ Build Notes\n☑ Ship Phase 2").expect("n1");
        assert_eq!(n1.title, "Release Plan");
        assert!(n1.snippet().contains("Build Notes"));

        let n2 = store.create_note(None, "Grocery List\nCoffee beans\nOat milk").expect("n2");
        store.set_pinned(n2.id, true).expect("pin");

        let all = store.list_notes(FolderFilter::All, "").expect("list all");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, n2.id, "pinned note sorts first");

        let hits = store.list_notes(FolderFilter::All, "coffee").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, n2.id);

        store.soft_delete_note(n2.id).expect("soft delete");
        let counts = store.smart_counts().expect("counts");
        assert_eq!(counts, SmartCounts { all: 1, pinned: 0, deleted: 1 });

        store.restore_note(n2.id).expect("restore");
        assert_eq!(store.smart_counts().expect("counts2").all, 2);

        store.soft_delete_note(n1.id).expect("trash n1");
        let future = unix_now() + (TRASH_RETENTION_DAYS + 1) * SECONDS_PER_DAY;
        assert_eq!(store.purge_expired_trash(future).expect("purge"), 1);
        assert_eq!(store.smart_counts().expect("counts3").deleted, 0);
    }

    #[test]
    fn checklist_toggle_and_markdown_export_round_trip() {
        assert_eq!(toggle_checklist_line("Buy milk"), "☐ Buy milk");
        assert_eq!(toggle_checklist_line("☐ Buy milk"), "☑ Buy milk");
        assert_eq!(toggle_checklist_line("☑ Buy milk"), "☐ Buy milk");
        assert_eq!(toggle_checklist_line("  - [ ] Nested"), "  ☑ Nested");

        let note = Note {
            id: 1,
            folder_id: None,
            title: "Tasks".to_owned(),
            body: "Tasks\n☐ First\n☑ Second".to_owned(),
            pinned: false,
            deleted_at: None,
            created_at: 0,
            updated_at: 0,
        };
        assert_eq!(export_markdown(&note), "Tasks\n- [ ] First\n- [x] Second\n");
    }

    #[test]
    fn derive_title_handles_blank_and_prefixed_lines() {
        assert_eq!(derive_title("   \n\n"), "New Note");
        assert_eq!(derive_title("## Meeting Notes\nDetails"), "Meeting Notes");
        assert_eq!(derive_title("☐ First task"), "First task");
    }

    #[test]
    fn format_timestamp_respects_12h_and_24h_preferences() {
        let now = 1_766_900_000_i64;
        let t12 = format_timestamp_with(now - 60, now, false);
        let t24 = format_timestamp_with(now - 60, now, true);
        assert!(t12.ends_with("AM") || t12.ends_with("PM"), "expected 12h AM/PM, got {t12}");
        assert!(!t24.contains("AM") && !t24.contains("PM") && t24.contains(':'), "expected 24h, got {t24}");
    }
}
